use super::*;

// ============================================================================
// Discord REST API v10 Client
// ============================================================================

#[derive(Debug, Deserialize)]
pub(super) struct DiscordRateLimitBody {
    #[serde(default)]
    retry_after: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub(super) struct DiscordApiErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    code: Option<i64>,
}

#[derive(Clone)]
pub(super) struct DiscordApi {
    client: reqwest::Client,
    token: BotToken,
    base_url: String,
}

impl fmt::Debug for DiscordApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscordApi")
            .field("base_url", &self.base_url)
            .field("token", &self.token)
            .finish()
    }
}

impl DiscordApi {
    pub(super) fn new(token: BotToken) -> Result<Self, ChannelError> {
        Self::with_base_url(token, DISCORD_API_BASE.to_owned())
    }

    pub(super) fn with_base_url(token: BotToken, base_url: String) -> Result<Self, ChannelError> {
        let user_agent = format!(
            "DiscordBot (https://github.com/rawprogress/hespa, {})",
            env!("CARGO_PKG_VERSION")
        );
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .user_agent(user_agent);
        if base_url.starts_with("http://127.0.0.1") || base_url.starts_with("http://localhost") {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        Ok(Self {
            client,
            token,
            base_url: base_url.trim_end_matches('/').to_owned(),
        })
    }

    pub(super) fn channel_messages_url(&self, channel_id: &str) -> String {
        format!("{}/channels/{channel_id}/messages", self.base_url)
    }

    /// Channel type via `GET /channels/{id}` (1 = DM, 3 = group DM, others = guild).
    pub(super) async fn channel_type(&self, channel_id: &str) -> Result<u64, ChannelError> {
        if channel_id.is_empty() || !channel_id.chars().all(|c| c.is_ascii_digit()) {
            return Err(ChannelError::DiscordApi {
                description: format!("invalid channel id `{channel_id}`"),
            });
        }
        let url = format!("{}/channels/{channel_id}", self.base_url);
        let resp = self
            .client
            .get(&url)
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bot {}", self.token.as_str()),
            )
            .send()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ChannelError::DiscordApi {
                description: Self::format_error_response(status, resp).await,
            });
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;
        body.get("type")
            .and_then(Value::as_u64)
            .ok_or_else(|| ChannelError::DiscordApi {
                description: "channel response has no `type`".to_owned(),
            })
    }

    pub(super) fn channel_typing_url(&self, channel_id: &str) -> String {
        format!("{}/channels/{channel_id}/typing", self.base_url)
    }

    pub(super) fn interaction_callback_url(
        &self,
        interaction_id: &str,
        interaction_token: &str,
    ) -> String {
        format!(
            "{}/interactions/{interaction_id}/{interaction_token}/callback",
            self.base_url
        )
    }

    pub(super) async fn extract_retry_after(resp: reqwest::Response) -> Duration {
        clamp_retry_after_secs(Self::extract_retry_after_raw(resp).await)
    }

    /// Unclamped `retry_after` hint (body first, then header) in seconds.
    pub(super) async fn extract_retry_after_raw(resp: reqwest::Response) -> Option<f64> {
        let header_secs = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<f64>().ok());
        let body_secs = resp
            .json::<DiscordRateLimitBody>()
            .await
            .ok()
            .and_then(|r| r.retry_after);
        body_secs.or(header_secs)
    }

    pub(super) async fn format_error_response(
        status: reqwest::StatusCode,
        resp: reqwest::Response,
    ) -> String {
        resp.json::<DiscordApiErrorBody>()
            .await
            .ok()
            .and_then(|e| match (e.code, e.message) {
                (Some(code), Some(msg)) => Some(format!("HTTP {status} (code {code}): {msg}")),
                (None, Some(msg)) => Some(format!("HTTP {status}: {msg}")),
                _ => None,
            })
            .unwrap_or_else(|| format!("HTTP {status}"))
    }

    pub(super) async fn send_message(
        &self,
        channel_id: &str,
        text: &str,
    ) -> Result<(), ChannelError> {
        self.send_chunks(channel_id, &discord_chunks(text), None)
            .await
            .map(|_| ())
            .map_err(|e| e.error)
    }

    /// Sends pre-split chunks in order (components on the last one) and returns the last
    /// message id. On failure reports how many chunks were already delivered.
    pub(super) async fn send_chunks(
        &self,
        channel_id: &str,
        chunks: &[String],
        components: Option<&Value>,
    ) -> Result<Option<String>, ChunkSendError> {
        let url = self.channel_messages_url(channel_id);
        let auth_header = format!("Bot {}", self.token.as_str());
        let last_idx = chunks.len().saturating_sub(1);
        let mut last_msg_id: Option<String> = None;

        for (idx, chunk) in chunks.iter().enumerate() {
            let trimmed = chunk.trim();
            if trimmed.is_empty() {
                continue;
            }
            let body = match components {
                Some(components) if idx == last_idx => json!({
                    "content": trimmed,
                    "components": components,
                }),
                _ => json!({ "content": trimmed }),
            };
            let parsed = self
                .post_json_with_retry(&url, Some(&auth_header), &body, "send_message")
                .await
                .map_err(|error| ChunkSendError::new(idx, error))?;
            if idx == last_idx {
                last_msg_id = parsed
                    .as_ref()
                    .and_then(|v| v.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
        }

        Ok(last_msg_id)
    }

    /// Edits a message's content (when given) and replaces its components.
    pub(super) async fn edit_message(
        &self,
        channel_id: &str,
        message_id: &str,
        content: Option<&str>,
        components: &Value,
    ) -> Result<(), ChannelError> {
        let url = format!(
            "{}/channels/{channel_id}/messages/{message_id}",
            self.base_url
        );
        let auth_header = format!("Bot {}", self.token.as_str());
        let mut obj = serde_json::Map::new();
        obj.insert("components".to_owned(), components.clone());
        if let Some(text) = content {
            obj.insert("content".to_owned(), json!(text));
        }
        let body = Value::Object(obj);

        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .patch(&url)
                .header(reqwest::header::AUTHORIZATION, &auth_header)
                .json(&body)
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && attempt + 1 < MAX_RATE_LIMIT_ATTEMPTS
            {
                let wait = Self::extract_retry_after(resp).await;
                warn!(
                    wait_secs = wait.as_secs_f64(),
                    attempt = attempt + 1,
                    "Discord rate-limited message edit; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            let err_detail = Self::format_error_response(status, resp).await;
            return Err(ChannelError::DiscordApi {
                description: err_detail,
            });
        }

        Err(ChannelError::DiscordApi {
            description: "Discord message edit rate-limit retry exhausted".to_owned(),
        })
    }

    pub(super) async fn respond_interaction_update(
        &self,
        interaction_id: &str,
        interaction_token: &str,
        content: &str,
        components: Option<&Value>,
    ) -> Result<(), ChannelError> {
        let url = self.interaction_callback_url(interaction_id, interaction_token);
        let body = json!({
            "type": 7,
            "data": {
                "content": content,
                "components": components.cloned().unwrap_or_else(|| json!([]))
            }
        });
        let _ = self
            .post_json_with_retry(&url, None, &body, "interaction_update")
            .await?;
        Ok(())
    }

    pub(super) async fn respond_interaction_ephemeral(
        &self,
        interaction_id: &str,
        interaction_token: &str,
        content: &str,
    ) -> Result<(), ChannelError> {
        let url = self.interaction_callback_url(interaction_id, interaction_token);
        let body = json!({
            "type": 4,
            "data": {
                "content": content,
                "flags": 64
            }
        });
        let _ = self
            .post_json_with_retry(&url, None, &body, "interaction_ephemeral")
            .await?;
        Ok(())
    }

    pub(super) async fn send_typing(&self, channel_id: &str) -> Result<(), ChannelError> {
        let url = self.channel_typing_url(channel_id);
        let auth_header = format!("Bot {}", self.token.as_str());
        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .post(&url)
                .header(reqwest::header::AUTHORIZATION, &auth_header)
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && attempt + 1 < MAX_RATE_LIMIT_ATTEMPTS
            {
                let wait = Self::extract_retry_after(resp).await;
                tokio::time::sleep(wait).await;
                continue;
            }
            let err_detail = Self::format_error_response(status, resp).await;
            return Err(ChannelError::DiscordApi {
                description: err_detail,
            });
        }
        Ok(())
    }

    pub(super) async fn post_json_with_retry(
        &self,
        url: &str,
        auth_header: Option<&str>,
        body: &Value,
        op_label: &str,
    ) -> Result<Option<Value>, ChannelError> {
        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let mut req = self.client.post(url).json(body);
            if let Some(auth) = auth_header {
                req = req.header(reqwest::header::AUTHORIZATION, auth);
            }
            let resp = req
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            if status.is_success() {
                let parsed = resp.json::<Value>().await.ok();
                return Ok(parsed);
            }

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && attempt + 1 >= MAX_RATE_LIMIT_ATTEMPTS
            {
                return Err(ChannelError::RateLimited {
                    service: "Discord",
                    description: format!("{op_label} still rate-limited after retries"),
                    retry_after_secs: Self::extract_retry_after_raw(resp).await,
                });
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let wait = Self::extract_retry_after(resp).await;
                warn!(
                    op = op_label,
                    attempt = attempt + 1,
                    wait_secs = wait.as_secs_f64(),
                    "Discord rate-limited request; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            let err_detail = Self::format_error_response(status, resp).await;
            return Err(ChannelError::DiscordApi {
                description: err_detail,
            });
        }

        Err(ChannelError::DiscordApi {
            description: format!("Discord {op_label} rate-limit retry exhausted"),
        })
    }

    pub(super) async fn send_message_with_files(
        &self,
        channel_id: &str,
        content: Option<&str>,
        files: &[(String, String, Vec<u8>)],
    ) -> Result<(), ChannelError> {
        if files.is_empty() {
            if let Some(text) = content {
                return self.send_message(channel_id, text).await;
            }
            return Ok(());
        }

        let (content_type, body) = build_discord_multipart_payload(content, files);
        let url = self.channel_messages_url(channel_id);
        let auth_header = format!("Bot {}", self.token.as_str());

        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .post(&url)
                .header(reqwest::header::AUTHORIZATION, &auth_header)
                .header(reqwest::header::CONTENT_TYPE, &content_type)
                .body(body.clone())
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && attempt + 1 < MAX_RATE_LIMIT_ATTEMPTS
            {
                let wait = Self::extract_retry_after(resp).await;
                warn!(
                    attempt = attempt + 1,
                    wait_secs = wait.as_secs_f64(),
                    "Discord rate-limited multipart upload; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            let err_detail = Self::format_error_response(status, resp).await;
            return Err(ChannelError::DiscordApi {
                description: err_detail,
            });
        }

        Err(ChannelError::DiscordApi {
            description: "Discord multipart upload rate-limit retry exhausted".to_owned(),
        })
    }

    pub(super) async fn download_attachment(
        &self,
        url: &str,
        dest_path: &Path,
        max_bytes: u64,
    ) -> Result<(PathBuf, u64), ChannelError> {
        if !url.starts_with("https://") {
            return Err(ChannelError::DiscordApi {
                description: "refusing non-HTTPS attachment URL".to_owned(),
            });
        }

        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        if !resp.status().is_success() {
            return Err(ChannelError::DiscordApi {
                description: format!("attachment download failed with HTTP {}", resp.status()),
            });
        }

        if let Some(len) = resp.content_length()
            && let Err(reason) = check_upload_size(len, max_bytes)
        {
            return Err(ChannelError::DiscordApi {
                description: reason,
            });
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        let size_bytes = bytes.len() as u64;
        if let Err(reason) = check_upload_size(size_bytes, max_bytes) {
            return Err(ChannelError::DiscordApi {
                description: reason,
            });
        }

        if let Some(parent) = dest_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(dest_path, &bytes).await?;

        Ok((dest_path.to_path_buf(), size_bytes))
    }
}

/// Builds a Discord API v10 `multipart/form-data` payload with `payload_json` and `files[n]`.
pub(crate) fn build_discord_multipart_payload(
    content: Option<&str>,
    files: &[(String, String, Vec<u8>)],
) -> (String, Vec<u8>) {
    let attachments: Vec<Value> = files
        .iter()
        .enumerate()
        .map(|(idx, (filename, _, _))| {
            json!({
                "id": idx,
                "filename": sanitize_filename(filename),
            })
        })
        .collect();

    let mut payload_obj = serde_json::Map::new();
    if let Some(text) = content.map(str::trim).filter(|s| !s.is_empty()) {
        payload_obj.insert("content".to_owned(), json!(text));
    }
    payload_obj.insert("attachments".to_owned(), Value::Array(attachments));
    let payload_json = Value::Object(payload_obj).to_string();

    let mut mp = MultipartBuilder::new();
    mp.field("payload_json", &payload_json);
    for (idx, (filename, mime_type, bytes)) in files.iter().enumerate() {
        let field_name = format!("files[{idx}]");
        mp.file(&field_name, filename, mime_type, bytes);
    }
    mp.finish()
}
