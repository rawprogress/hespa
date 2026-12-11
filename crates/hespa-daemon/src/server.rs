//! Axum HTTP + WebSocket server for the Hespa daemon.
//!
//! Speaks versioned `ClientFrame` / `ServerFrame` JSON messages over `/ws`
//! with a mandatory `Hello` handshake, bounded per-client queues, and
//! replay-on-subscribe semantics, plus authenticated `/mcp` and `/hooks/{job_id}` endpoints.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::hub::peer_tokens::PeerGrant;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use hespa_proto::ws_close::{CLOSE_WAIT, close_handshake};
use hespa_proto::{
    ClientFrame, DEFAULT_KANBAN_BOARD, DeliverableKind, FEATURE_CHANNEL_DELIVERY,
    FEATURE_CHANNEL_STATUS, FEATURE_HUB, FEATURE_IDENTITY_LINKS, FEATURE_INTERACTIVE_PROMPTS,
    FEATURE_NEEDS_YOU, FEATURE_PAGED_HISTORY, FEATURE_UPDATE_STATUS, GoalActionKind, InboxMode,
    LoopActionKind, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, ServerFrame,
};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{RwLock, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::manager::{DaemonBroadcast, SessionManager, health_json, health_json_detailed};
use crate::update::UpdateCommand;

mod broadcast;
mod dispatch;
mod handlers;
mod http_security;
mod socket;

use broadcast::*;
use dispatch::*;
use handlers::*;
pub(crate) use http_security::*;
use socket::*;

const CLIENT_QUEUE_CAPACITY: usize = 256;

/// Persisted event seqs remembered per subscription to skip duplicates after a resync.
const RECENT_DELIVERED_SEQS: usize = 64;

/// Persisted events already delivered to one connection for one subscribed session.
/// Lets the broadcast forwarder resync from the store after it lagged, without
/// dropping events or sending the ones the client already has.
#[derive(Debug, Default)]
struct DeliveredSeqs {
    /// Every persisted event up to this seq was delivered (or is history the client
    /// already loaded through its own replay).
    base: i64,
    /// Individually delivered seqs above `base` (bounded; may arrive out of order).
    recent: VecDeque<i64>,
}

impl DeliveredSeqs {
    fn new(base: i64) -> Self {
        Self {
            base,
            recent: VecDeque::new(),
        }
    }

    fn delivered(&self, seq: i64) -> bool {
        seq <= self.base || self.recent.contains(&seq)
    }

    fn record(&mut self, seq: i64) {
        if self.recent.len() == RECENT_DELIVERED_SEQS
            && let Some(oldest) = self.recent.pop_front()
        {
            self.base = self.base.max(oldest);
        }
        self.recent.push_back(seq);
    }

    fn advance_base(&mut self, seq: i64) {
        self.base = self.base.max(seq);
        let base = self.base;
        self.recent.retain(|s| *s > base);
    }
}

type Subscriptions = Arc<RwLock<HashMap<Uuid, DeliveredSeqs>>>;

static NEXT_PROXY_ID: AtomicU64 = AtomicU64::new(1);

struct RemoteProxyHandle {
    proxy_id: u64,
    cmd_tx: mpsc::Sender<ClientFrame>,
    relay_task: JoinHandle<()>,
}

type RemoteProxies = Arc<RwLock<HashMap<(String, Uuid), RemoteProxyHandle>>>;

/// Where `dispatch_frame` sends the answers to one client frame: the connection's outbound
/// queue. Answers to a `request` frame are wrapped in a `reply` carrying its id.
#[derive(Clone)]
struct ReplyTx {
    tx: mpsc::Sender<ServerFrame>,
    request_id: Option<Arc<str>>,
    state: Arc<ReplyState>,
}

/// The client connection closed (its outbound queue is gone).
#[derive(Debug)]
struct ConnectionClosed;

#[derive(Default)]
struct ReplyState {
    /// A background task answers later (see [`ReplyTx::deferred`]).
    deferred: AtomicBool,
}

impl ReplyTx {
    fn new(tx: mpsc::Sender<ServerFrame>, request_id: Option<String>) -> Self {
        Self {
            tx,
            request_id: request_id.map(Arc::from),
            state: Arc::default(),
        }
    }

    fn wrap(&self, frame: ServerFrame) -> ServerFrame {
        match &self.request_id {
            Some(id) => ServerFrame::Reply {
                request_id: id.to_string(),
                frame: Box::new(frame),
            },
            None => frame,
        }
    }

    /// Queues `frame`; fails once the connection is gone.
    async fn send(&self, frame: ServerFrame) -> Result<(), ConnectionClosed> {
        self.tx
            .send(self.wrap(frame))
            .await
            .map_err(|_| ConnectionClosed)
    }

    /// The untagged queue, for frames that are not the answer (relayed event streams).
    fn untagged(&self) -> mpsc::Sender<ServerFrame> {
        self.tx.clone()
    }

    /// A handle for a background task that answers later; dropping it ends the request
    /// (`request_done`).
    fn deferred(&self) -> DeferredReply {
        self.state.deferred.store(true, Ordering::Relaxed);
        DeferredReply(self.clone())
    }

    /// The id for the `request_done` that ends the request once `dispatch_frame` returns
    /// (a deferred answer sends its own when the background task finishes).
    fn done_id(&self) -> Option<String> {
        let id = self.request_id.as_ref()?;
        (!self.state.deferred.load(Ordering::Relaxed)).then(|| id.to_string())
    }
}

/// [`ReplyTx`] owned by a background task (see [`ReplyTx::deferred`]).
struct DeferredReply(ReplyTx);

impl std::ops::Deref for DeferredReply {
    type Target = ReplyTx;
    fn deref(&self) -> &ReplyTx {
        &self.0
    }
}

impl Drop for DeferredReply {
    fn drop(&mut self) {
        if let Some(id) = &self.0.request_id {
            let _ = self.0.tx.try_send(ServerFrame::RequestDone {
                request_id: id.to_string(),
            });
        }
    }
}

/// Builds the Axum `Router` backed by `SessionManager`.
pub fn build_router(manager: Arc<SessionManager>) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .route("/ws", get(ws_handler))
        .route("/mcp", post(crate::mcp::mcp_http_handler))
        .route("/hooks/github", post(crate::github::github_webhook_handler))
        .route("/hooks/{job_id}", post(webhook_handler))
        .route("/deliverables/{id}", get(deliverable_handler))
        .route(
            "/attachments/{session_id}/{seq}/{index}",
            get(attachment_image_handler),
        )
        .route("/v1/models", get(crate::openai_api::list_models_handler))
        .route(
            "/v1/chat/completions",
            post(crate::openai_api::chat_completions_handler),
        )
        .route("/v1/runs", post(crate::openai_api::create_run_handler))
        .route(
            "/auth/status",
            get(crate::remote::http::auth_status_handler),
        )
        .route(
            "/auth/pair",
            post(crate::remote::http::pair_handler).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/auth/logout", post(crate::remote::http::logout_handler))
        .route(
            "/push/config",
            get(crate::remote::http::push_config_handler),
        )
        .route(
            "/push/subscribe",
            post(crate::remote::http::push_subscribe_handler).layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/push/unsubscribe",
            post(crate::remote::http::push_unsubscribe_handler).layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/push/action/{token}",
            post(crate::remote::http::push_action_handler),
        )
        .with_state(manager)
}

/// Builds the Axum `Router` merging the daemon API with an external Web UI router.
///
/// The Web UI routes get the `?token=` → session-cookie exchange.
pub fn build_router_with_web(manager: Arc<SessionManager>, web_router: Router) -> Router {
    let web_router = web_router.layer(axum::middleware::from_fn_with_state(
        Arc::clone(&manager),
        crate::remote::http::token_exchange_middleware,
    ));
    build_router(manager).merge(web_router)
}

/// Validator for Web PWA session cookies, for routers outside this crate (the PWA's
/// upload endpoint).
pub fn web_session_validator(
    manager: &Arc<SessionManager>,
) -> Arc<dyn Fn(&HeaderMap) -> bool + Send + Sync> {
    let manager = Arc::clone(manager);
    Arc::new(move |headers: &HeaderMap| manager.remote().session_from_headers(headers).is_some())
}

/// Normalizes unspecified wildcard bind addresses (`0.0.0.0` / `[::]`) to
/// loopback (`127.0.0.1` / `[::1]`) when constructing the internal `/mcp` URL.
pub fn loopback_mcp_url(bound: SocketAddr) -> String {
    let port = bound.port();
    match bound.ip() {
        std::net::IpAddr::V4(ip) if ip.is_unspecified() => format!("http://127.0.0.1:{port}/mcp"),
        std::net::IpAddr::V4(ip) => format!("http://{ip}:{port}/mcp"),
        std::net::IpAddr::V6(ip) if ip.is_unspecified() => format!("http://[::1]:{port}/mcp"),
        std::net::IpAddr::V6(ip) => format!("http://[{ip}]:{port}/mcp"),
    }
}

/// Starts the daemon listener on `addr` and serves until the future is dropped
/// or `shutdown` completes.
pub async fn serve(addr: SocketAddr, manager: Arc<SessionManager>) -> Result<(), std::io::Error> {
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    manager.set_mcp_url(loopback_mcp_url(bound)).await;
    manager.remote().set_listen_addr(bound);
    manager.complete_startup();
    info!(%bound, "hespa daemon listening");
    let app = build_router(manager);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// Starts the daemon listener on `addr` with an embedded Web UI router mounted.
pub async fn serve_with_web(
    addr: SocketAddr,
    manager: Arc<SessionManager>,
    web_router: Router,
) -> Result<(), std::io::Error> {
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    manager.set_mcp_url(loopback_mcp_url(bound)).await;
    manager.remote().set_listen_addr(bound);
    manager.complete_startup();
    info!(%bound, "hespa daemon + web ui listening");
    let app = build_router_with_web(manager, web_router);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// Extracts peer `SocketAddr` when `into_make_service_with_connect_info` is active,
/// returning `None` cleanly in in-process `oneshot` / raw router tests.
pub(crate) struct MaybePeerAddr(pub(crate) Option<SocketAddr>);

impl<S: Send + Sync> FromRequestParts<S> for MaybePeerAddr {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0);
        Ok(Self(addr))
    }
}

#[cfg(test)]
mod tests;
