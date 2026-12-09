//! OpenAI-compatible HTTP API (`/v1/models`, `/v1/chat/completions`, `/v1/runs`).
//!
//! Security & architectural invariants:
//! - Strictly guarded by daemon Bearer authentication (`Authorization: Bearer <token>`)
//!   AND `Origin` header validation (mitigating CSWSH / cross-origin browser requests).
//! - Backed directly by Hespa's untouched official CLI bots via `SessionManager` —
//!   never reimplements any agent loop or provider wire client.
//! - Honors `Idempotency-Key` headers on `POST /v1/runs` and `POST /v1/chat/completions`
//!   to prevent duplicate turn execution on retries.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use futures_util::stream;
use hespa_proto::{Bot, EventPayload, InboxMode, SessionKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio::time::timeout;
use uuid::Uuid;

use crate::manager::{DaemonBroadcast, SessionManager};

const IDEMPOTENCY_TTL: Duration = Duration::from_secs(3600);
const IDEMPOTENCY_MAX_ENTRIES: usize = 512;
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(180);

/// Bounded in-memory idempotency cache for `/v1/runs` and `/v1/chat/completions`.
#[derive(Debug, Default)]
pub struct IdempotencyStore {
    entries: Mutex<HashMap<String, CachedResponse>>,
}

#[derive(Debug, Clone)]
struct CachedResponse {
    stored_at: Instant,
    status: u16,
    body: Value,
}

impl IdempotencyStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn get(&self, key: &str) -> Option<(StatusCode, Value)> {
        let mut guard = self.entries.lock().await;
        let now = Instant::now();
        guard.retain(|_, v| now.duration_since(v.stored_at) < IDEMPOTENCY_TTL);
        guard.get(key).map(|entry| {
            let status = StatusCode::from_u16(entry.status).unwrap_or(StatusCode::OK);
            (status, entry.body.clone())
        })
    }

    pub async fn put(&self, key: String, status: StatusCode, body: Value) {
        let mut guard = self.entries.lock().await;
        let now = Instant::now();
        guard.retain(|_, v| now.duration_since(v.stored_at) < IDEMPOTENCY_TTL);
        if guard.len() >= IDEMPOTENCY_MAX_ENTRIES
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.stored_at)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
        guard.insert(
            key,
            CachedResponse {
                stored_at: now,
                status: status.as_u16(),
                body,
            },
        );
    }
}

#[derive(Debug, Deserialize)]
pub struct ChatCompletionRequest {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub stream: bool,
    #[serde(default)]
    pub session_id: Option<Uuid>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: Value,
}

#[derive(Debug, Deserialize)]
pub struct CreateRunRequest {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub mode: Option<InboxMode>,
}

fn check_openai_auth(manager: &SessionManager, headers: &HeaderMap) -> Result<(), Response> {
    if let Err(msg) = crate::server::validate_origin_header(headers, false) {
        return Err(openai_error(StatusCode::FORBIDDEN, "forbidden", msg));
    }

    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let expected = manager.auth_token();
    let valid = supplied
        .is_some_and(|tok| crate::server::constant_time_eq(tok.as_bytes(), expected.as_bytes()));
    if !valid {
        return Err(openai_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "Missing or invalid Bearer token",
        ));
    }

    Ok(())
}

fn openai_error(status: StatusCode, error_type: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "message": message,
                "type": error_type,
                "code": status.as_u16()
            }
        })),
    )
        .into_response()
}

fn extract_idempotency_key(headers: &HeaderMap, scope: &str) -> Option<String> {
    headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(|k| format!("{scope}:{k}"))
}

fn extract_message_text(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

fn format_messages_prompt(messages: &[ChatMessage]) -> Result<String, String> {
    if messages.is_empty() {
        return Err("`messages` must contain at least one message".to_owned());
    }
    if messages.len() == 1 {
        let single = extract_message_text(&messages[0].content);
        let trimmed = single.trim();
        if trimmed.is_empty() {
            return Err("message content cannot be empty".to_owned());
        }
        return Ok(trimmed.to_owned());
    }

    let mut sections = Vec::with_capacity(messages.len());
    for msg in messages {
        let text = extract_message_text(&msg.content);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let role = msg.role.trim();
        if role.eq_ignore_ascii_case("user") && messages.len() == 1 {
            sections.push(trimmed.to_owned());
        } else {
            sections.push(format!("[{role}]\n{trimmed}"));
        }
    }
    if sections.is_empty() {
        return Err("all messages had empty content".to_owned());
    }
    Ok(sections.join("\n\n"))
}

fn resolve_target_bot(manager: &SessionManager, model: Option<&str>) -> Result<Bot, Response> {
    let bots = manager.list_bots().map_err(|err| {
        openai_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            &err.to_string(),
        )
    })?;
    if bots.is_empty() {
        return Err(openai_error(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "No Hespa bots are configured",
        ));
    }

    let requested = model.map(str::trim).filter(|s| !s.is_empty());
    let Some(raw_model) = requested else {
        return Ok(bots[0].clone());
    };
    if raw_model.eq_ignore_ascii_case("default") || raw_model.eq_ignore_ascii_case("hespa/default")
    {
        return Ok(bots[0].clone());
    }

    let bot_name = raw_model
        .strip_prefix("hespa/")
        .or_else(|| raw_model.strip_prefix("HESPA/"))
        .unwrap_or(raw_model);

    bots.iter()
        .find(|b| b.name == bot_name)
        .or_else(|| bots.iter().find(|b| b.name.eq_ignore_ascii_case(bot_name)))
        .cloned()
        .ok_or_else(|| {
            openai_error(
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                &format!(
                    "Model `{raw_model}` not found; call GET /v1/models for available Hespa bots"
                ),
            )
        })
}

fn resolve_target_session(
    manager: &SessionManager,
    bot: &Bot,
    explicit_session_id: Option<Uuid>,
) -> Result<Uuid, Response> {
    if let Some(sid) = explicit_session_id {
        let session = manager.get_session(sid).map_err(|err| {
            openai_error(
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                &err.to_string(),
            )
        })?;
        if session.bot_id != bot.id {
            return Err(openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "session_id does not belong to the requested model/bot",
            ));
        }
        return Ok(session.id);
    }

    let sessions = manager.list_sessions(bot.id).map_err(|err| {
        openai_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            &err.to_string(),
        )
    })?;
    sessions
        .into_iter()
        .find(|s| s.kind == SessionKind::Main)
        .map(|s| s.id)
        .ok_or_else(|| {
            openai_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                &format!("bot `{}` has no Main session", bot.name),
            )
        })
}

/// `GET /v1/models` — lists configured Hespa bots as `hespa/<bot_name>`.
pub async fn list_models_handler(
    State(manager): State<Arc<SessionManager>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = check_openai_auth(&manager, &headers) {
        return resp;
    }

    let bots = match manager.list_bots() {
        Ok(list) => list,
        Err(err) => {
            return openai_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                &err.to_string(),
            );
        }
    };

    let data: Vec<Value> = bots
        .into_iter()
        .map(|bot| {
            json!({
                "id": format!("hespa/{}", bot.name),
                "object": "model",
                "created": bot.created_at.timestamp(),
                "owned_by": "hespa",
                "hespa_bot_id": bot.id,
                "hespa_engine": bot.engine.as_str(),
            })
        })
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "object": "list",
            "data": data
        })),
    )
        .into_response()
}

/// What a broadcast means for the turn of one chat-completion request.
enum TurnSignal {
    /// An engine event of this request's own turn.
    Event(EventPayload),
    /// The request's inbox item could not be dispatched.
    Failed(String),
    /// Unrelated: another session, or another turn of the same session.
    Ignore,
}

/// Follows exactly one delivery's turn on the daemon broadcast. Session events are
/// ignored until the inbox pump dispatched this delivery, so the output and result of a
/// turn that was already running (or queued earlier) are never attributed to it.
struct TurnFilter {
    session_id: Uuid,
    delivery_id: Uuid,
    started: bool,
}

impl TurnFilter {
    fn new(session_id: Uuid, delivery_id: Uuid) -> Self {
        Self {
            session_id,
            delivery_id,
            started: false,
        }
    }

    fn accept(&mut self, msg: DaemonBroadcast) -> TurnSignal {
        match msg {
            DaemonBroadcast::TurnDispatched {
                session_id,
                delivery_id,
            } if session_id == self.session_id && delivery_id == self.delivery_id => {
                self.started = true;
                TurnSignal::Ignore
            }
            DaemonBroadcast::DeliveryFailed {
                session_id,
                delivery_id,
                message,
            } if session_id == self.session_id && delivery_id == self.delivery_id => {
                TurnSignal::Failed(message)
            }
            DaemonBroadcast::Event(ev) if self.started && ev.session_id == self.session_id => {
                TurnSignal::Event(ev.payload)
            }
            _ => TurnSignal::Ignore,
        }
    }
}

/// `POST /v1/runs` — submits a durable turn with `Idempotency-Key` deduplication.
pub async fn create_run_handler(
    State(manager): State<Arc<SessionManager>>,
    headers: HeaderMap,
    Json(req): Json<CreateRunRequest>,
) -> Response {
    if let Err(resp) = check_openai_auth(&manager, &headers) {
        return resp;
    }

    let idem_key = extract_idempotency_key(&headers, "runs");
    if let Some(ref key) = idem_key
        && let Some((status, cached)) = manager.openai_idempotency().get(key).await
    {
        return (status, Json(cached)).into_response();
    }

    let prompt = if let Some(p) = req
        .prompt
        .as_deref()
        .or(req.input.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        p.to_owned()
    } else if !req.messages.is_empty() {
        match format_messages_prompt(&req.messages) {
            Ok(p) => p,
            Err(msg) => {
                return openai_error(StatusCode::BAD_REQUEST, "invalid_request_error", &msg);
            }
        }
    } else {
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "provide `prompt`, `input`, or non-empty `messages`",
        );
    };

    let bot = match resolve_target_bot(&manager, req.model.as_deref()) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let session_id = match resolve_target_session(&manager, &bot, req.session_id) {
        Ok(sid) => sid,
        Err(resp) => return resp,
    };

    let run_id = Uuid::new_v4();
    let mode = req.mode.unwrap_or(InboxMode::Queue);
    if let Err(err) = manager.send_message(session_id, run_id, prompt, mode).await {
        return openai_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            &err.to_string(),
        );
    }

    let body = json!({
        "run_id": run_id,
        "session_id": session_id,
        "status": "queued",
        "model": format!("hespa/{}", bot.name)
    });

    if let Some(key) = idem_key {
        manager
            .openai_idempotency()
            .put(key, StatusCode::ACCEPTED, body.clone())
            .await;
    }

    (StatusCode::ACCEPTED, Json(body)).into_response()
}

/// `POST /v1/chat/completions` — OpenAI Chat Completions (JSON or SSE streaming)
/// backed directly by Hespa's untouched official CLI bots.
pub async fn chat_completions_handler(
    State(manager): State<Arc<SessionManager>>,
    headers: HeaderMap,
    Json(req): Json<ChatCompletionRequest>,
) -> Response {
    if let Err(resp) = check_openai_auth(&manager, &headers) {
        return resp;
    }

    let idem_key = extract_idempotency_key(&headers, "chat");
    if !req.stream
        && let Some(ref key) = idem_key
        && let Some((status, cached)) = manager.openai_idempotency().get(key).await
    {
        return (status, Json(cached)).into_response();
    }

    let prompt = match format_messages_prompt(&req.messages) {
        Ok(p) => p,
        Err(msg) => return openai_error(StatusCode::BAD_REQUEST, "invalid_request_error", &msg),
    };

    let bot = match resolve_target_bot(&manager, req.model.as_deref()) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let session_id = match resolve_target_session(&manager, &bot, req.session_id) {
        Ok(sid) => sid,
        Err(resp) => return resp,
    };

    // Subscribe BEFORE submitting the turn so zero streaming/completion events can race ahead.
    let mut bcast_rx = manager.subscribe();
    let delivery_id = Uuid::new_v4();
    if let Err(err) = manager
        .send_message(session_id, delivery_id, prompt, InboxMode::Queue)
        .await
    {
        return openai_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            &err.to_string(),
        );
    }

    // Only this request's own turn counts: when the session is busy, the running turn's
    // output and result belong to another request and must never be returned here.
    let mut turn = TurnFilter::new(session_id, delivery_id);
    let completion_id = format!("chatcmpl-{}", Uuid::new_v4().simple());
    let created = Utc::now().timestamp();
    let model_id = format!("hespa/{}", bot.name);

    if req.stream {
        let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(64);
        tokio::spawn(async move {
            // Initial role chunk.
            let role_chunk = json!({
                "id": completion_id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model_id,
                "choices": [{
                    "index": 0,
                    "delta": { "role": "assistant" },
                    "finish_reason": Value::Null
                }]
            });
            if tx
                .send(Ok(Event::default().data(role_chunk.to_string())))
                .await
                .is_err()
            {
                return;
            }

            let mut saw_delta = false;
            let deadline = tokio::time::sleep(COMPLETION_TIMEOUT);
            tokio::pin!(deadline);

            loop {
                tokio::select! {
                    _ = &mut deadline => {
                        let stop_chunk = json!({
                            "id": completion_id,
                            "object": "chat.completion.chunk",
                            "created": created,
                            "model": model_id,
                            "choices": [{
                                "index": 0,
                                "delta": {},
                                "finish_reason": "length"
                            }]
                        });
                        let _ = tx.send(Ok(Event::default().data(stop_chunk.to_string()))).await;
                        let _ = tx.send(Ok(Event::default().data("[DONE]"))).await;
                        break;
                    }
                    msg = bcast_rx.recv() => {
                        match msg {
                            Ok(msg) => {
                                let payload = match turn.accept(msg) {
                                    TurnSignal::Event(payload) => payload,
                                    TurnSignal::Failed(message) => EventPayload::Error { message },
                                    TurnSignal::Ignore => continue,
                                };
                                match payload {
                                    EventPayload::TextDelta { text } if !text.is_empty() => {
                                        saw_delta = true;
                                        let chunk = json!({
                                            "id": completion_id,
                                            "object": "chat.completion.chunk",
                                            "created": created,
                                            "model": model_id,
                                            "choices": [{
                                                "index": 0,
                                                "delta": { "content": text },
                                                "finish_reason": Value::Null
                                            }]
                                        });
                                        if tx.send(Ok(Event::default().data(chunk.to_string()))).await.is_err() {
                                            break;
                                        }
                                    }
                                    EventPayload::AssistantText { text, .. } if !saw_delta && !text.is_empty() => {
                                        let chunk = json!({
                                            "id": completion_id,
                                            "object": "chat.completion.chunk",
                                            "created": created,
                                            "model": model_id,
                                            "choices": [{
                                                "index": 0,
                                                "delta": { "content": text },
                                                "finish_reason": Value::Null
                                            }]
                                        });
                                        if tx.send(Ok(Event::default().data(chunk.to_string()))).await.is_err() {
                                            break;
                                        }
                                    }
                                    EventPayload::TurnComplete { result_text, .. } => {
                                        if !saw_delta
                                            && let Some(rt) = result_text.filter(|s| !s.is_empty())
                                        {
                                            let chunk = json!({
                                                "id": completion_id,
                                                "object": "chat.completion.chunk",
                                                "created": created,
                                                "model": model_id,
                                                "choices": [{
                                                    "index": 0,
                                                    "delta": { "content": rt },
                                                    "finish_reason": Value::Null
                                                }]
                                            });
                                            let _ = tx.send(Ok(Event::default().data(chunk.to_string()))).await;
                                        }
                                        let stop_chunk = json!({
                                            "id": completion_id,
                                            "object": "chat.completion.chunk",
                                            "created": created,
                                            "model": model_id,
                                            "choices": [{
                                                "index": 0,
                                                "delta": {},
                                                "finish_reason": "stop"
                                            }]
                                        });
                                        let _ = tx.send(Ok(Event::default().data(stop_chunk.to_string()))).await;
                                        let _ = tx.send(Ok(Event::default().data("[DONE]"))).await;
                                        break;
                                    }
                                    EventPayload::Error { message } => {
                                        let err_chunk = json!({
                                            "id": completion_id,
                                            "object": "chat.completion.chunk",
                                            "created": created,
                                            "model": model_id,
                                            "choices": [{
                                                "index": 0,
                                                "delta": { "content": format!("Error: {message}") },
                                                "finish_reason": "stop"
                                            }]
                                        });
                                        let _ = tx.send(Ok(Event::default().data(err_chunk.to_string()))).await;
                                        let _ = tx.send(Ok(Event::default().data("[DONE]"))).await;
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });

        let stream = stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        return Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response();
    }

    // Non-streaming JSON response: wait for TurnComplete on this session.
    let collected = timeout(COMPLETION_TIMEOUT, async {
        let mut assistant_chunks: Vec<String> = Vec::new();
        let mut delta_buf = String::new();

        loop {
            match bcast_rx.recv().await {
                Ok(msg) => match turn.accept(msg) {
                    TurnSignal::Event(payload) => match payload {
                        EventPayload::TextDelta { text } => delta_buf.push_str(&text),
                        EventPayload::AssistantText { text, .. } => {
                            if !text.trim().is_empty() {
                                assistant_chunks.push(text);
                            }
                        }
                        EventPayload::TurnComplete {
                            result_text,
                            is_error,
                            usage,
                            ..
                        } => {
                            let content = if !assistant_chunks.is_empty() {
                                assistant_chunks.join("\n\n")
                            } else if !delta_buf.trim().is_empty() {
                                delta_buf
                            } else {
                                result_text.unwrap_or_default()
                            };
                            if is_error && content.trim().is_empty() {
                                return Err("engine turn failed".to_owned());
                            }
                            return Ok((content, usage.input_tokens, usage.output_tokens));
                        }
                        EventPayload::Error { message } => {
                            return Err(message);
                        }
                        _ => {}
                    },
                    TurnSignal::Failed(message) => return Err(message),
                    TurnSignal::Ignore => {}
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    return Err("daemon event bus closed before turn completed".to_owned());
                }
            }
        }
    })
    .await;

    let (content, prompt_tokens, completion_tokens) = match collected {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(msg)) => {
            return openai_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &msg);
        }
        Err(_) => {
            return openai_error(
                StatusCode::GATEWAY_TIMEOUT,
                "timeout_error",
                "Timed out waiting for bot completion",
            );
        }
    };

    let body = json!({
        "id": completion_id,
        "object": "chat.completion",
        "created": created,
        "model": model_id,
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": content
            },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens.saturating_add(completion_tokens)
        }
    });

    if let Some(key) = idem_key {
        manager
            .openai_idempotency()
            .put(key, StatusCode::OK, body.clone())
            .await;
    }

    (StatusCode::OK, Json(body)).into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use hespa_engine::replay::ReplayEngineFactory;
    use hespa_proto::{AuthMode, CreateBotSpec, EngineKind, PermissionMode, ReasoningEffort};
    use tower::ServiceExt;

    use crate::db::Store;
    use crate::server::build_router;

    async fn read_body_string(resp: Response) -> String {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn openai_api_auth_models_runs_idempotency_and_streaming() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(store, engine, None, "test-host".to_owned());
        let token = mgr.auth_token().to_owned();

        let ws = tmp.path().join("bot-api");
        let _ = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "coder".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Engineer".to_owned(),
                model: Some("opus".to_owned()),
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        let app = build_router(Arc::clone(&mgr));

        // 1. Missing Bearer token -> 401
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/models")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // 2. Cross-origin request -> 403
        let cross_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/models")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::HOST, "127.0.0.1:7420")
                    .header(header::ORIGIN, "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN);

        // 3. GET /v1/models returns hespa/coder
        let models_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/models")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(models_resp.status(), StatusCode::OK);
        let models_json: Value =
            serde_json::from_str(&read_body_string(models_resp).await).unwrap();
        assert_eq!(models_json["data"][0]["id"], "hespa/coder");

        // 4. POST /v1/runs with Idempotency-Key deduplicates repeat calls
        let run_req_body = json!({
            "model": "hespa/coder",
            "prompt": "Check repository status"
        })
        .to_string();
        let run1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/runs")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("idempotency-key", "run-idem-1")
                    .body(Body::from(run_req_body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(run1.status(), StatusCode::ACCEPTED);
        let run1_json: Value = serde_json::from_str(&read_body_string(run1).await).unwrap();

        let run2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/runs")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("idempotency-key", "run-idem-1")
                    .body(Body::from(run_req_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(run2.status(), StatusCode::ACCEPTED);
        let run2_json: Value = serde_json::from_str(&read_body_string(run2).await).unwrap();
        assert_eq!(run1_json["run_id"], run2_json["run_id"]);
        assert_eq!(run1_json["session_id"], run2_json["session_id"]);

        // 5. POST /v1/chat/completions (non-streaming JSON + Idempotency-Key)
        let chat_body = json!({
            "model": "hespa/coder",
            "messages": [{"role": "user", "content": "Say hello"}],
            "stream": false
        })
        .to_string();
        let chat1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("idempotency-key", "chat-idem-1")
                    .body(Body::from(chat_body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(chat1.status(), StatusCode::OK);
        let chat1_json: Value = serde_json::from_str(&read_body_string(chat1).await).unwrap();
        assert_eq!(chat1_json["object"], "chat.completion");
        assert_eq!(chat1_json["model"], "hespa/coder");
        assert!(
            chat1_json["choices"][0]["message"]["content"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );

        let chat2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("idempotency-key", "chat-idem-1")
                    .body(Body::from(chat_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let chat2_json: Value = serde_json::from_str(&read_body_string(chat2).await).unwrap();
        assert_eq!(chat1_json["id"], chat2_json["id"]);

        // 6. POST /v1/chat/completions with stream=true returns SSE chunks + [DONE]
        let sse_body = json!({
            "model": "hespa/coder",
            "messages": [{"role": "user", "content": "Stream reply"}],
            "stream": true
        })
        .to_string();
        let sse_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(sse_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sse_resp.status(), StatusCode::OK);
        let sse_text = read_body_string(sse_resp).await;
        assert!(sse_text.contains("chat.completion.chunk"));
        assert!(sse_text.contains("data: [DONE]"));
    }

    #[tokio::test]
    async fn chat_completion_reply_excludes_subagent_text() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::from_jsonl(include_str!(
            "../../hespa-engine/tests/fixtures/claude_2_1_340_subagent_background.jsonl"
        )));
        let mgr = SessionManager::new(store, engine, None, "test-host".to_owned());
        let token = mgr.auth_token().to_owned();
        let ws = tmp.path().join("bot-api");
        let _ = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "coder".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Engineer".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let app = build_router(Arc::clone(&mgr));

        for stream in [false, true] {
            let body = json!({
                "model": "hespa/coder",
                "messages": [{"role": "user", "content": "Run the subagent"}],
                "stream": stream
            })
            .to_string();
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/chat/completions")
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let raw = read_body_string(resp).await;
            let text = if stream {
                raw.lines()
                    .filter_map(|l| l.strip_prefix("data: "))
                    .filter_map(|d| serde_json::from_str::<Value>(d).ok())
                    .filter_map(|v| {
                        v["choices"][0]["delta"]["content"]
                            .as_str()
                            .map(str::to_owned)
                    })
                    .collect::<String>()
            } else {
                serde_json::from_str::<Value>(&raw).unwrap()["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            };
            // Main-thread answer is present; the subagent's own report is not.
            assert!(text.contains("Both results are in hand."), "{text}");
            assert!(!text.contains("(both in /tmp/hespa-fixture/)"), "{text}");
        }
    }
}
