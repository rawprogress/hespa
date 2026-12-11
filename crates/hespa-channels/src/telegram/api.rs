use super::*;

#[derive(Clone)]
pub(super) struct TelegramApi {
    client: reqwest::Client,
    token: String,
    base_url: String,
}

impl fmt::Debug for TelegramApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramApi")
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl TelegramApi {
    pub(super) fn new(token: String) -> Result<Self, ChannelError> {
        Self::with_base_url(token, TELEGRAM_API_BASE.to_owned())
    }

    pub(super) fn with_base_url(token: String, base_url: String) -> Result<Self, ChannelError> {
        let mut builder =
            reqwest::Client::builder().timeout(Duration::from_secs(HTTP_TIMEOUT_SECS));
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

    /// The bot's own user id: the numeric prefix of the token (`<id>:<secret>`).
    pub(super) fn bot_user_id(&self) -> Option<i64> {
        self.token.split(':').next()?.parse().ok()
    }

    /// The bot's `@username` (`getMe`), used to detect mentions in group chats.
    pub(super) async fn get_me_username(&self) -> Result<Option<String>, ChannelError> {
        #[derive(Deserialize)]
        struct Me {
            #[serde(default)]
            username: Option<String>,
        }
        Ok(self
            .post_json_with_retry::<Me>("getMe", &json!({}))
            .await?
            .and_then(|me| me.username))
    }

    pub(super) fn method_url(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.base_url, self.token)
    }

    pub(super) fn file_url(&self, file_path: &str) -> String {
        format!(
            "{}/file/bot{}/{}",
            self.base_url,
            self.token,
            file_path.trim_start_matches('/')
        )
    }

    pub(super) async fn post_json_with_retry<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        body: &Value,
    ) -> Result<Option<T>, ChannelError> {
        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .post(self.method_url(method))
                .json(body)
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            let header_retry = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<f64>().ok());

            let parsed: TgApiResponse<T> = resp
                .json()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            if parsed.ok {
                return Ok(parsed.result);
            }

            let is_rate_limited =
                status == reqwest::StatusCode::TOO_MANY_REQUESTS || parsed.error_code == Some(429);
            let retry_after = parsed
                .parameters
                .as_ref()
                .and_then(|p| p.retry_after)
                .or(header_retry);
            if is_rate_limited && attempt + 1 >= MAX_RATE_LIMIT_ATTEMPTS {
                return Err(ChannelError::RateLimited {
                    service: "Telegram",
                    description: format!("{method} still rate-limited after retries"),
                    retry_after_secs: retry_after,
                });
            }
            if is_rate_limited {
                let wait = clamp_retry_after_secs(retry_after);
                warn!(
                    method,
                    attempt = attempt + 1,
                    wait_secs = wait.as_secs_f64(),
                    "Telegram API returned 429; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            return Err(ChannelError::TelegramApi {
                description: parsed
                    .description
                    .unwrap_or_else(|| format!("{method} failed")),
            });
        }

        Err(ChannelError::TelegramApi {
            description: format!("Telegram {method} rate-limit retry exhausted"),
        })
    }

    pub(super) async fn get_updates(
        &self,
        offset: Option<i64>,
        timeout_secs: u64,
    ) -> Result<Vec<TgUpdate>, ChannelError> {
        let mut body = json!({
            "timeout": timeout_secs,
            "allowed_updates": ["message", "callback_query"],
        });
        if let Some(off) = offset
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("offset".to_owned(), json!(off));
        }

        Ok(self
            .post_json_with_retry::<Vec<TgUpdate>>("getUpdates", &body)
            .await?
            .unwrap_or_default())
    }

    pub(super) async fn send_message(
        &self,
        chat_id: i64,
        text: &str,
        reply_markup: Option<&Value>,
    ) -> Result<Option<i64>, ChannelError> {
        self.send_chunks(chat_id, &telegram_chunks(text), reply_markup, None)
            .await
            .map_err(|e| e.error)
    }

    /// Sends pre-split chunks in order (markup on the last one, `quote` = the message id the
    /// first one replies to) and returns the last message id. On failure reports how many
    /// chunks were already delivered.
    pub(super) async fn send_chunks(
        &self,
        chat_id: i64,
        chunks: &[String],
        reply_markup: Option<&Value>,
        mut quote: Option<i64>,
    ) -> Result<Option<i64>, ChunkSendError> {
        let last_idx = chunks.len().saturating_sub(1);
        let mut last_msg_id: Option<i64> = None;

        for (idx, chunk) in chunks.iter().enumerate() {
            let trimmed = chunk.trim();
            if trimmed.is_empty() {
                continue;
            }
            // Agent Markdown is rendered as Telegram HTML; if Telegram rejects the
            // entities, the chunk is resent as plain text.
            let mut body = json!({
                "chat_id": chat_id,
                "text": markdown_to_telegram_html(trimmed),
                "parse_mode": "HTML",
            });
            if let Some(message_id) = quote.take()
                && let Some(obj) = body.as_object_mut()
            {
                // A deleted original must not make the reply fail.
                obj.insert(
                    "reply_parameters".to_owned(),
                    json!({ "message_id": message_id, "allow_sending_without_reply": true }),
                );
            }
            if idx == last_idx
                && let Some(markup) = reply_markup
                && let Some(obj) = body.as_object_mut()
            {
                obj.insert("reply_markup".to_owned(), markup.clone());
            }

            let res: Option<Value> = match self.post_json_with_retry("sendMessage", &body).await {
                Err(ChannelError::TelegramApi { description })
                    if is_entity_parse_error(&description) =>
                {
                    warn!(chat_id, error = %description, "Telegram rejected HTML; resending as plain text");
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("text".to_owned(), json!(trimmed));
                        obj.remove("parse_mode");
                    }
                    self.post_json_with_retry("sendMessage", &body)
                        .await
                        .map_err(|error| ChunkSendError::new(idx, error))?
                }
                other => other.map_err(|error| ChunkSendError::new(idx, error))?,
            };
            if idx == last_idx {
                last_msg_id = res
                    .as_ref()
                    .and_then(|v| v.get("message_id"))
                    .and_then(Value::as_i64);
            }
        }

        Ok(last_msg_id)
    }

    pub(super) async fn send_chat_action(
        &self,
        chat_id: i64,
        action: &str,
    ) -> Result<(), ChannelError> {
        let body = json!({
            "chat_id": chat_id,
            "action": action,
        });
        let _: Option<Value> = self.post_json_with_retry("sendChatAction", &body).await?;
        Ok(())
    }

    /// Replaces a message's text and inline keyboard (`None` removes every button).
    pub(super) async fn edit_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        text: &str,
        reply_markup: Option<&Value>,
    ) -> Result<(), ChannelError> {
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": markdown_to_telegram_html(text),
            "parse_mode": "HTML",
            "reply_markup": reply_markup.cloned().unwrap_or_else(|| json!({ "inline_keyboard": [] })),
        });
        match self
            .post_json_with_retry::<Value>("editMessageText", &body)
            .await
        {
            Err(ChannelError::TelegramApi { description })
                if is_entity_parse_error(&description) =>
            {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("text".to_owned(), json!(text));
                    obj.remove("parse_mode");
                }
                let _: Option<Value> = self.post_json_with_retry("editMessageText", &body).await?;
            }
            other => {
                other?;
            }
        }
        Ok(())
    }

    pub(super) async fn clear_reply_markup(
        &self,
        chat_id: i64,
        message_id: i64,
    ) -> Result<(), ChannelError> {
        let body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "reply_markup": {
                "inline_keyboard": []
            }
        });
        let _: Option<Value> = self
            .post_json_with_retry("editMessageReplyMarkup", &body)
            .await?;
        Ok(())
    }

    pub(super) async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
    ) -> Result<(), ChannelError> {
        let mut body = json!({
            "callback_query_id": callback_query_id,
        });
        if let Some(msg) = text
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("text".to_owned(), json!(msg));
        }

        let _: Option<Value> = self
            .post_json_with_retry("answerCallbackQuery", &body)
            .await?;
        Ok(())
    }

    pub(super) async fn download_file(
        &self,
        file_id: &str,
        dest_path: &Path,
    ) -> Result<(PathBuf, u64), ChannelError> {
        let file_info: Option<TgFile> = self
            .post_json_with_retry("getFile", &json!({ "file_id": file_id }))
            .await?;

        let file_path =
            file_info
                .and_then(|f| f.file_path)
                .ok_or_else(|| ChannelError::TelegramApi {
                    description: "getFile response missing file_path".to_owned(),
                })?;

        let bytes_resp = self
            .client
            .get(self.file_url(&file_path))
            .send()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        if !bytes_resp.status().is_success() {
            return Err(ChannelError::TelegramApi {
                description: format!("file download failed with HTTP {}", bytes_resp.status()),
            });
        }

        if let Some(len) = bytes_resp.content_length()
            && let Err(reason) = check_upload_size(len, MAX_INBOUND_ATTACHMENT_BYTES)
        {
            return Err(ChannelError::TelegramApi {
                description: reason,
            });
        }

        let bytes = bytes_resp
            .bytes()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        let size_bytes = bytes.len() as u64;
        if let Err(reason) = check_upload_size(size_bytes, MAX_INBOUND_ATTACHMENT_BYTES) {
            return Err(ChannelError::TelegramApi {
                description: reason,
            });
        }

        if let Some(parent) = dest_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(dest_path, &bytes).await?;

        Ok((dest_path.to_path_buf(), size_bytes))
    }

    pub(super) async fn send_photo_bytes(
        &self,
        chat_id: i64,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
        caption: Option<&str>,
    ) -> Result<(), ChannelError> {
        self.send_multipart_file(
            "sendPhoto",
            "photo",
            chat_id,
            filename,
            mime_type,
            bytes,
            caption,
        )
        .await
    }

    pub(super) async fn send_document_bytes(
        &self,
        chat_id: i64,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
        caption: Option<&str>,
    ) -> Result<(), ChannelError> {
        self.send_multipart_file(
            "sendDocument",
            "document",
            chat_id,
            filename,
            mime_type,
            bytes,
            caption,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_multipart_file(
        &self,
        method: &str,
        field_name: &str,
        chat_id: i64,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
        caption: Option<&str>,
    ) -> Result<(), ChannelError> {
        let mut mp = MultipartBuilder::new();
        mp.field("chat_id", &chat_id.to_string());
        if let Some(cap) = caption.map(str::trim).filter(|s| !s.is_empty()) {
            let safe_cap = truncate_chars(cap, 1_000);
            mp.field("caption", &safe_cap);
        }
        mp.file(field_name, filename, mime_type, bytes);
        let (content_type, body) = mp.finish();

        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .post(self.method_url(method))
                .header(reqwest::header::CONTENT_TYPE, &content_type)
                .body(body.clone())
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            let header_retry = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<f64>().ok());

            let parsed: TgApiResponse<Value> = resp
                .json()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            if parsed.ok {
                return Ok(());
            }

            let is_rate_limited =
                status == reqwest::StatusCode::TOO_MANY_REQUESTS || parsed.error_code == Some(429);
            let retry_after = parsed
                .parameters
                .as_ref()
                .and_then(|p| p.retry_after)
                .or(header_retry);
            if is_rate_limited && attempt + 1 >= MAX_RATE_LIMIT_ATTEMPTS {
                return Err(ChannelError::RateLimited {
                    service: "Telegram",
                    description: format!("{method} still rate-limited after retries"),
                    retry_after_secs: retry_after,
                });
            }
            if is_rate_limited {
                let wait = clamp_retry_after_secs(retry_after);
                warn!(
                    method,
                    attempt = attempt + 1,
                    wait_secs = wait.as_secs_f64(),
                    "Telegram multipart upload returned 429; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            return Err(ChannelError::TelegramApi {
                description: parsed
                    .description
                    .unwrap_or_else(|| format!("{method} failed")),
            });
        }

        Err(ChannelError::TelegramApi {
            description: format!("Telegram {method} rate-limit retry exhausted"),
        })
    }
}
