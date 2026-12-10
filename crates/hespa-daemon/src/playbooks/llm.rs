//! Dual execution backend for Hespa Playbooks:
//! 1. **Generic OpenAI-compatible HTTP endpoint** (`[playbooks.llm]`) — works with Ollama,
//!    oMLX, LM Studio, vLLM, llama.cpp, OpenRouter, or cloud APIs (with optional Vision `image_url`).
//! 2. **Zero-config Hespa Bot fallback** — spawns an isolated read-only ephemeral turn via the
//!    selected Hespa bot (`claude`, `codex`, `gemini`, or `agy`) without touching its native system prompt.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use hespa_engine::{EngineFactory, LaunchConfig};
use hespa_proto::{Attachment, Bot, EventPayload, PermissionMode, PlaybookLlmConfig, SandboxMode};
use serde_json::{Value, json};
use tokio::time::timeout;
use uuid::Uuid;

const LLM_TURN_TIMEOUT: Duration = Duration::from_secs(600);

/// Execution backend selected for a Playbook observation, synthesis, or consult call.
#[derive(Clone)]
pub enum PlaybookBackend {
    OpenAiCompatible {
        config: PlaybookLlmConfig,
        http_client: reqwest::Client,
    },
    HespaBot {
        bot: Bot,
        engine_factory: Arc<dyn EngineFactory>,
    },
}

impl std::fmt::Debug for PlaybookBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OpenAiCompatible { config, .. } => f
                .debug_struct("OpenAiCompatible")
                .field("base_url", &config.base_url)
                .field("model", &config.model)
                .field("supports_vision", &config.supports_vision)
                .finish(),
            Self::HespaBot { bot, .. } => f
                .debug_struct("HespaBot")
                .field("bot", &bot.name)
                .field("engine", &bot.engine)
                .finish(),
        }
    }
}

impl PlaybookBackend {
    /// Returns `true` when this backend can accept multimodal visual frames/images.
    pub fn supports_vision(&self) -> bool {
        match self {
            Self::OpenAiCompatible { config, .. } => config.supports_vision,
            Self::HespaBot { .. } => true,
        }
    }

    /// Executes a Playbook analysis turn with optional shared prefix messages (for KV prefix caching)
    /// and optional visual frame attachments.
    pub async fn complete(
        &self,
        system_prompt: &str,
        prefix_messages: &[(String, String)],
        user_prompt: &str,
        image_paths: &[PathBuf],
        max_tokens: u32,
    ) -> Result<String, String> {
        match self {
            Self::OpenAiCompatible {
                config,
                http_client,
            } => {
                call_openai_compatible(
                    config,
                    http_client,
                    system_prompt,
                    prefix_messages,
                    user_prompt,
                    image_paths,
                    max_tokens,
                )
                .await
            }
            Self::HespaBot {
                bot,
                engine_factory,
            } => {
                call_hespa_bot(
                    bot,
                    engine_factory,
                    system_prompt,
                    prefix_messages,
                    user_prompt,
                    image_paths,
                )
                .await
            }
        }
    }
}

fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if host_unbracketed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host_unbracketed
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn build_llm_http_client(endpoint: &str, fallback: &reqwest::Client) -> reqwest::Client {
    let mut builder = reqwest::Client::builder().timeout(LLM_TURN_TIMEOUT);
    if is_loopback_url(endpoint) {
        // Bypass system HTTP_PROXY for loopback local LLM servers (Ollama, oMLX, LM Studio, llama.cpp).
        builder = builder.no_proxy();
    }
    builder.build().unwrap_or_else(|_| fallback.clone())
}

async fn call_openai_compatible(
    cfg: &PlaybookLlmConfig,
    shared_client: &reqwest::Client,
    system_prompt: &str,
    prefix_messages: &[(String, String)],
    user_prompt: &str,
    image_paths: &[PathBuf],
    max_tokens: u32,
) -> Result<String, String> {
    let base = cfg.base_url.trim().trim_end_matches('/');
    if base.is_empty() || cfg.model.trim().is_empty() {
        return Err("playbooks.llm requires non-empty `base_url` and `model`".to_owned());
    }
    let endpoint = if base.ends_with("/chat/completions") {
        base.to_owned()
    } else {
        format!("{base}/chat/completions")
    };

    // Always use a 600s timeout client for OpenAI-compatible endpoints (loopback, LAN/Tailscale, and cloud),
    // applying `.no_proxy()` only for loopback URLs.
    let client = build_llm_http_client(&endpoint, shared_client);

    let mut messages: Vec<Value> = Vec::new();
    if prefix_messages.is_empty() {
        messages.push(json!({ "role": "system", "content": system_prompt }));
    } else {
        for (role, content) in prefix_messages {
            messages.push(json!({ "role": role, "content": content }));
        }
    }

    let user_content = if cfg.supports_vision && !image_paths.is_empty() {
        let mut parts: Vec<Value> = Vec::new();
        for img in image_paths {
            if let Ok(bytes) = fs::read(img) {
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                let mime = match img
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("png") => "image/png",
                    Some("webp") => "image/webp",
                    _ => "image/jpeg",
                };
                parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": format!("data:{mime};base64,{b64}") }
                }));
            }
        }
        parts.push(json!({ "type": "text", "text": user_prompt }));
        Value::Array(parts)
    } else {
        Value::String(user_prompt.to_owned())
    };
    messages.push(json!({ "role": "user", "content": user_content }));

    let body = json!({
        "model": cfg.model,
        "messages": messages,
        "max_tokens": max_tokens,
        "stream": false
    });

    let mut req = client.post(&endpoint).timeout(LLM_TURN_TIMEOUT).json(&body);
    if let Some(env_var) = cfg.api_key_env.as_deref()
        && !env_var.trim().is_empty()
        && let Ok(key) = std::env::var(env_var.trim())
        && !key.trim().is_empty()
    {
        req = req.bearer_auth(key.trim());
    }

    let resp = timeout(LLM_TURN_TIMEOUT, req.send())
        .await
        .map_err(|_| format!("LLM request to {endpoint} timed out"))?
        .map_err(|e| format!("LLM request to {endpoint} failed: {e}"))?;

    let status = resp.status();
    let raw_text = resp
        .text()
        .await
        .map_err(|e| format!("failed reading LLM response body: {e}"))?;

    if !status.is_success() {
        let preview: String = raw_text.chars().take(400).collect();
        return Err(format!("LLM endpoint returned HTTP {status}: {preview}"));
    }

    let parsed: Value = serde_json::from_str(&raw_text)
        .map_err(|e| format!("invalid JSON from LLM endpoint: {e}"))?;
    let content = parsed["choices"][0]["message"]["content"]
        .as_str()
        .or_else(|| parsed["choices"][0]["text"].as_str())
        .unwrap_or("")
        .trim()
        .to_owned();

    if content.is_empty() {
        return Err("LLM endpoint returned an empty completion".to_owned());
    }
    Ok(content)
}

async fn call_hespa_bot(
    bot: &Bot,
    engine_factory: &Arc<dyn EngineFactory>,
    system_prompt: &str,
    prefix_messages: &[(String, String)],
    user_prompt: &str,
    image_paths: &[PathBuf],
) -> Result<String, String> {
    let mut combined_prompt = String::new();
    for (role, content) in prefix_messages {
        if role == "user" {
            combined_prompt.push_str(content);
            combined_prompt.push_str("\n\n---\n\n");
        }
    }
    combined_prompt.push_str(user_prompt);

    let attachments: Vec<Attachment> = image_paths
        .iter()
        .map(|p| {
            let path = p.to_string_lossy().into_owned();
            let guessed = Attachment::guess_media_type(&path);
            let media_type = if guessed.starts_with("image/") {
                guessed.to_owned()
            } else {
                "image/jpeg".to_owned()
            };
            Attachment::Image { path, media_type }
        })
        .collect();

    let config = LaunchConfig {
        acp: bot.acp.clone(),
        extra_env: Vec::new(),
        engine: bot.engine,
        engine_session_id: Uuid::new_v4(),
        resume: false,
        fork_from_session_id: None,
        workspace_path: PathBuf::from(&bot.workspace_path),
        model: bot.model.clone(),
        effort: bot.effort,
        auth_mode: bot.auth_mode.clone(),
        permissions: PermissionMode::Plan,
        mcp_config_path: None,
        append_system_prompt: Some(format!(
            "{system_prompt}\nDo not edit repository files; return ONLY the requested Markdown."
        )),
        sandbox: SandboxMode::Off,
        sandbox_image: None,
        sandbox_network_none: false,
        session_name: None,
        state_dir: None,
        extra_mcp_servers: Default::default(),
        antigravity_profile_dir: None,
    };

    let (handle, mut rx) = engine_factory
        .spawn(config)
        .await
        .map_err(|e| format!("failed spawning bot `{}` for playbook turn: {e}", bot.name))?;

    if let Err(err) = handle
        .send_user_message_with_attachments(Uuid::new_v4(), &combined_prompt, &attachments)
        .await
    {
        let _ = handle.stop().await;
        return Err(format!(
            "failed sending playbook turn to `{}`: {err}",
            bot.name
        ));
    }

    let collected = timeout(LLM_TURN_TIMEOUT, async {
        let mut texts = Vec::new();
        let mut result_text: Option<String> = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                EventPayload::AssistantText { text, .. } => {
                    if !text.trim().is_empty() {
                        texts.push(text.trim().to_owned());
                    }
                }
                EventPayload::TurnComplete {
                    result_text: rt,
                    is_error,
                    ..
                } => {
                    result_text = rt;
                    if is_error && texts.is_empty() {
                        return Err(
                            result_text.unwrap_or_else(|| "playbook bot turn failed".to_owned())
                        );
                    }
                    break;
                }
                EventPayload::Error { message } => return Err(message),
                _ => {}
            }
        }
        if !texts.is_empty() {
            Ok(texts.join("\n\n"))
        } else {
            Ok(result_text.unwrap_or_default())
        }
    })
    .await;

    let _ = handle.stop().await;

    match collected {
        Ok(Ok(txt)) if !txt.trim().is_empty() => Ok(txt),
        Ok(Ok(_)) => Err(format!(
            "bot `{}` returned an empty playbook response",
            bot.name
        )),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(format!(
            "playbook turn on bot `{}` timed out after {}s",
            bot.name,
            LLM_TURN_TIMEOUT.as_secs()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use hespa_engine::{EngineCapabilities, EngineError, EngineHandle, EngineHealth};
    use hespa_proto::{AuthMode, EngineKind, PermissionBehavior, ReasoningEffort, TurnUsage};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;
    use tokio::sync::mpsc;

    #[derive(Debug)]
    struct CapturingHandle {
        tx: mpsc::Sender<EventPayload>,
        captured_prompt: Arc<Mutex<Option<String>>>,
        captured_attachments: Arc<Mutex<Vec<Attachment>>>,
    }

    impl EngineHandle for CapturingHandle {
        fn send_user_message<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _delivery_id: Uuid,
            text: &'life1 str,
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let text = text.to_owned();
            Box::pin(async move {
                *self.captured_prompt.lock().unwrap() = Some(text);
                let _ = self
                    .tx
                    .send(EventPayload::AssistantText {
                        text: "plain-only".to_owned(),
                        thinking_duration_ms: None,
                    })
                    .await;
                let _ = self
                    .tx
                    .send(EventPayload::TurnComplete {
                        usage: TurnUsage::default(),
                        is_error: false,
                        result_text: None,
                    })
                    .await;
                Ok(())
            })
        }

        fn send_user_message_with_attachments<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            _delivery_id: Uuid,
            text: &'life1 str,
            attachments: &'life2 [Attachment],
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            let text = text.to_owned();
            let attachments = attachments.to_vec();
            Box::pin(async move {
                *self.captured_prompt.lock().unwrap() = Some(text);
                *self.captured_attachments.lock().unwrap() = attachments;
                let _ = self
                    .tx
                    .send(EventPayload::AssistantText {
                        text: "## Observed".to_owned(),
                        thinking_duration_ms: None,
                    })
                    .await;
                let _ = self
                    .tx
                    .send(EventPayload::TurnComplete {
                        usage: TurnUsage::default(),
                        is_error: false,
                        result_text: None,
                    })
                    .await;
                Ok(())
            })
        }

        fn respond_permission<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _request_id: &'life1 str,
            _behavior: PermissionBehavior,
            _original_input: Value,
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn interrupt<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn stop<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn capabilities(&self) -> EngineCapabilities {
            EngineCapabilities {
                supports_streaming: true,
                supports_resume: false,
                supports_interrupt: false,
                supports_interactive_permissions: false,
            }
        }
    }

    #[derive(Debug)]
    struct CapturingFactory {
        captured_prompt: Arc<Mutex<Option<String>>>,
        captured_attachments: Arc<Mutex<Vec<Attachment>>>,
    }

    impl EngineFactory for CapturingFactory {
        fn spawn<'life0, 'async_trait>(
            &'life0 self,
            _config: LaunchConfig,
        ) -> Pin<
            Box<
                dyn Future<
                        Output = Result<
                            (Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>),
                            EngineError,
                        >,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let (tx, rx) = mpsc::channel(16);
                let handle = CapturingHandle {
                    tx,
                    captured_prompt: Arc::clone(&self.captured_prompt),
                    captured_attachments: Arc::clone(&self.captured_attachments),
                };
                Ok((Box::new(handle) as Box<dyn EngineHandle>, rx))
            })
        }

        fn check_health<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<EngineHealth, EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                Ok(EngineHealth {
                    binary_path: "mock".to_owned(),
                    version: "1.0".to_owned(),
                    logged_in: true,
                    auth_method: None,
                    subscription_type: None,
                })
            })
        }
    }

    #[test]
    fn loopback_url_detection_handles_v4_v6_and_remote_hosts() {
        assert!(is_loopback_url(
            "http://127.0.0.1:11434/v1/chat/completions"
        ));
        assert!(is_loopback_url("http://localhost:8000/v1"));
        assert!(is_loopback_url("http://[::1]:8000/v1"));
        assert!(is_loopback_url("https://[::1]:8443/v1"));
        assert!(!is_loopback_url("http://100.64.0.5:8000/v1"));
        assert!(!is_loopback_url("http://192.168.1.50:11434/v1"));
        assert!(!is_loopback_url("https://api.openai.com/v1"));
        assert!(!is_loopback_url("http://localhost.evil.com/v1"));
    }

    #[tokio::test]
    async fn hespa_bot_backend_passes_actual_image_attachments() {
        let captured_prompt = Arc::new(Mutex::new(None));
        let captured_attachments = Arc::new(Mutex::new(Vec::new()));
        let factory: Arc<dyn EngineFactory> = Arc::new(CapturingFactory {
            captured_prompt: Arc::clone(&captured_prompt),
            captured_attachments: Arc::clone(&captured_attachments),
        });
        let bot = Bot {
            acp: None,
            id: Uuid::new_v4(),
            name: "analyst".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: "/tmp".to_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Plan,
            created_at: Utc::now(),
            isolated_profile: None,
        };
        let backend = PlaybookBackend::HespaBot {
            bot,
            engine_factory: factory,
        };
        let images = vec![
            PathBuf::from("/tmp/scratch/frame_01.png"),
            PathBuf::from("/tmp/scratch/frame_02.jpg"),
        ];

        let out = backend
            .complete("sys", &[], "Analyze diagram", &images, 1024)
            .await
            .unwrap();
        assert_eq!(out, "## Observed");

        let prompt = captured_prompt.lock().unwrap().clone().unwrap();
        assert!(!prompt.contains("Attached visual files to inspect"));
        assert!(!prompt.contains("/tmp/scratch/frame_01.png"));

        let atts = captured_attachments.lock().unwrap().clone();
        assert_eq!(atts.len(), 2);
        assert_eq!(
            atts[0],
            Attachment::Image {
                path: "/tmp/scratch/frame_01.png".to_owned(),
                media_type: "image/png".to_owned(),
            }
        );
        assert_eq!(
            atts[1],
            Attachment::Image {
                path: "/tmp/scratch/frame_02.jpg".to_owned(),
                media_type: "image/jpeg".to_owned(),
            }
        );
    }
}
