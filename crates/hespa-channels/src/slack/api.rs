use super::*;

// ============================================================================
// Slack Web API Client (with HTTP 429 Retry-After handling)
// ============================================================================

#[derive(Clone)]
pub(super) struct SlackApi {
    http: reqwest::Client,
    base_url: String,
    bot_token: SlackToken,
    app_token: SlackToken,
}

impl fmt::Debug for SlackApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackApi")
            .field("base_url", &self.base_url)
            .field("bot_token", &self.bot_token)
            .field("app_token", &self.app_token)
            .finish()
    }
}

impl SlackApi {
    pub(super) fn new(bot_token: SlackToken, app_token: SlackToken) -> Result<Self, ChannelError> {
        Self::with_base_url(bot_token, app_token, SLACK_API_BASE.to_owned())
    }

    pub(super) fn with_base_url(
        bot_token: SlackToken,
        app_token: SlackToken,
        base_url: String,
    ) -> Result<Self, ChannelError> {
        let mut builder =
            reqwest::Client::builder().timeout(Duration::from_secs(HTTP_TIMEOUT_SECS));
        if base_url.starts_with("http://127.0.0.1") || base_url.starts_with("http://localhost") {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|e| ChannelError::Http(e.to_string()))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            bot_token,
            app_token,
        })
    }

    /// Downloads a `url_private` file with the bot token (`files:read` scope).
    pub(super) async fn download_private_file(
        &self,
        url: &str,
        dest_path: &Path,
        max_bytes: u64,
    ) -> Result<(PathBuf, u64), ChannelError> {
        let local = url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
        if !url.starts_with("https://") && !local {
            return Err(ChannelError::SlackApi {
                description: "refusing non-HTTPS file URL".to_owned(),
            });
        }
        let resp = self
            .http
            .get(url)
            .bearer_auth(self.bot_token.as_str())
            .send()
            .await
            .map_err(|e| ChannelError::Http(e.without_url().to_string()))?;
        if !resp.status().is_success() {
            return Err(ChannelError::SlackApi {
                description: format!("file download failed with HTTP {}", resp.status()),
            });
        }
        let is_html = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/html"));
        if is_html {
            // Slack answers with its login page when the token lacks `files:read`.
            return Err(ChannelError::SlackApi {
                description: "file download returned HTML (add the `files:read` scope)".to_owned(),
            });
        }
        if let Some(len) = resp.content_length()
            && let Err(reason) = check_upload_size(len, max_bytes)
        {
            return Err(ChannelError::SlackApi {
                description: reason,
            });
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ChannelError::Http(e.without_url().to_string()))?;
        let size = bytes.len() as u64;
        if let Err(reason) = check_upload_size(size, max_bytes) {
            return Err(ChannelError::SlackApi {
                description: reason,
            });
        }
        if let Some(parent) = dest_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ChannelError::Http(format!("create media dir: {e}")))?;
        }
        tokio::fs::write(dest_path, &bytes)
            .await
            .map_err(|e| ChannelError::Http(format!("write attachment: {e}")))?;
        Ok((dest_path.to_path_buf(), size))
    }

    pub(super) async fn post_json(
        &self,
        method: &str,
        token: &SlackToken,
        body: &Value,
    ) -> Result<Value, ChannelError> {
        let url = format!("{}/{method}", self.base_url);
        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .http
                .post(&url)
                .bearer_auth(token.as_str())
                .json(body)
                .send()
                .await
                .map_err(|e| ChannelError::Http(e.to_string()))?;

            let status = resp.status();
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let retry_after = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<f64>().ok());
                if attempt + 1 < MAX_RATE_LIMIT_ATTEMPTS {
                    tokio::time::sleep(clamp_retry_after_secs(retry_after)).await;
                    continue;
                }
                return Err(ChannelError::RateLimited {
                    service: "Slack",
                    description: format!("HTTP 429 on `{method}` after retries"),
                    retry_after_secs: retry_after,
                });
            }

            let text = resp
                .text()
                .await
                .map_err(|e| ChannelError::Http(e.to_string()))?;
            if !status.is_success() {
                return Err(ChannelError::SlackApi {
                    description: format!("HTTP {status} calling `{method}`: {text}"),
                });
            }
            let parsed: Value =
                serde_json::from_str(&text).map_err(|e| ChannelError::SlackApi {
                    description: format!("invalid JSON from `{method}`: {e}"),
                })?;
            if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
                let err_code = parsed
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown_error");
                return Err(ChannelError::SlackApi {
                    description: format!("Slack `{method}` error: {err_code}"),
                });
            }
            return Ok(parsed);
        }
        Err(ChannelError::SlackApi {
            description: format!("Slack `{method}` exhausted retry attempts"),
        })
    }

    /// Calls `apps.connections.open` using the `xapp-...` App-Level token to obtain a
    /// fresh Socket Mode `wss://...` URL.
    pub(super) async fn open_socket_connection(&self) -> Result<String, ChannelError> {
        let resp = self
            .post_json("apps.connections.open", &self.app_token, &json!({}))
            .await?;
        let url = resp
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ChannelError::SlackApi {
                description: "apps.connections.open response missing `url`".to_owned(),
            })?;
        Ok(url.to_owned())
    }

    /// Sends a text message (automatically chunked) via `chat.postMessage`.
    pub(super) async fn post_message(
        &self,
        channel: &str,
        thread_ts: Option<&str>,
        text: &str,
    ) -> Result<Option<String>, ChannelError> {
        self.post_chunks(channel, thread_ts, &slack_chunks(text), None)
            .await
            .map_err(|e| e.error)
    }

    /// Sends pre-split chunks via `chat.postMessage` (Block Kit `blocks` on the last one, with
    /// that chunk as notification fallback text) and returns the last `ts`. On failure reports
    /// how many chunks were already delivered.
    pub(super) async fn post_chunks(
        &self,
        channel: &str,
        thread_ts: Option<&str>,
        chunks: &[String],
        blocks: Option<&Value>,
    ) -> Result<Option<String>, ChunkSendError> {
        let last_idx = chunks.len().saturating_sub(1);
        let mut last_ts = None;
        for (idx, chunk) in chunks.iter().enumerate() {
            let mut body = match blocks {
                Some(blocks) if idx == last_idx => json!({
                    "channel": channel,
                    "text": chunk,
                    "blocks": blocks,
                }),
                _ => json!({
                    "channel": channel,
                    "text": chunk,
                    "mrkdwn": true,
                }),
            };
            if let Some(ts) = thread_ts.filter(|s| !s.is_empty()) {
                body["thread_ts"] = json!(ts);
            }
            let resp = self
                .post_json("chat.postMessage", &self.bot_token, &body)
                .await
                .map_err(|error| ChunkSendError::new(idx, error))?;
            last_ts = resp.get("ts").and_then(Value::as_str).map(str::to_owned);
        }
        Ok(last_ts)
    }

    /// Updates an existing Slack message via `chat.update` (used to clear permission buttons).
    pub(super) async fn update_message(
        &self,
        channel: &str,
        ts: &str,
        text: &str,
        blocks: &Value,
    ) -> Result<(), ChannelError> {
        let body = json!({
            "channel": channel,
            "ts": ts,
            "text": text,
            "blocks": blocks,
        });
        let _ = self
            .post_json("chat.update", &self.bot_token, &body)
            .await?;
        Ok(())
    }

    /// Uploads a file using Slack's modern 3-step external upload API
    /// (`files.getUploadURLExternal` -> raw POST -> `files.completeUploadExternal`).
    pub(super) async fn upload_file_bytes(
        &self,
        channel: &str,
        thread_ts: Option<&str>,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
        initial_comment: Option<&str>,
    ) -> Result<(), ChannelError> {
        let safe_name = sanitize_filename(filename);
        let init_resp = self
            .post_json(
                "files.getUploadURLExternal",
                &self.bot_token,
                &json!({
                    "filename": safe_name,
                    "length": bytes.len(),
                }),
            )
            .await?;
        let upload_url = init_resp
            .get("upload_url")
            .and_then(Value::as_str)
            .ok_or_else(|| ChannelError::SlackApi {
                description: "files.getUploadURLExternal missing upload_url".to_owned(),
            })?;
        let file_id = init_resp
            .get("file_id")
            .and_then(Value::as_str)
            .ok_or_else(|| ChannelError::SlackApi {
                description: "files.getUploadURLExternal missing file_id".to_owned(),
            })?;

        let put_resp = self
            .http
            .post(upload_url)
            .header(reqwest::header::CONTENT_TYPE, mime_type)
            .body(bytes.to_vec())
            .send()
            .await
            .map_err(|e| ChannelError::Http(e.to_string()))?;
        if !put_resp.status().is_success() {
            return Err(ChannelError::SlackApi {
                description: format!("file upload PUT returned HTTP {}", put_resp.status()),
            });
        }

        let mut complete_body = json!({
            "files": [{ "id": file_id, "title": safe_name }],
            "channel_id": channel,
        });
        if let Some(ts) = thread_ts.filter(|s| !s.is_empty()) {
            complete_body["thread_ts"] = json!(ts);
        }
        if let Some(comment) = initial_comment.filter(|s| !s.is_empty()) {
            complete_body["initial_comment"] = json!(comment);
        }
        let _ = self
            .post_json(
                "files.completeUploadExternal",
                &self.bot_token,
                &complete_body,
            )
            .await?;
        Ok(())
    }
}
