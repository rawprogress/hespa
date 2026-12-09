//! HTTP endpoints for Web PWA login, pairing, Web Push subscriptions and notification
//! actions.
//!
//! | Route | Auth | Purpose |
//! |---|---|---|
//! | `GET /?token=…` | daemon token in the query | exchanged for a `hespa_session` cookie, then redirected to a token-free URL |
//! | `GET /auth/status` | none (reports state) | whether auth is required / present; refreshes the cookie |
//! | `POST /auth/pair` | one-time pairing code | exchanged for a `hespa_session` cookie |
//! | `POST /auth/logout` | session cookie | signs this browser out |
//! | `GET /push/config` | daemon auth | VAPID public key |
//! | `POST /push/subscribe`, `POST /push/unsubscribe` | daemon auth | manage this browser's push subscription |
//! | `POST /push/action/{token}` | signed action token | Allow / Deny a pending prompt from a notification |

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use hespa_proto::{PermissionBehavior, WebSessionOrigin};
use serde::Deserialize;
use serde_json::json;
use tracing::{info, warn};

use super::action::ActionDecision;
use super::{clear_session_cookie, session_cookie, session_cookie_value};
use crate::manager::SessionManager;
use crate::server::{self, MaybePeerAddr};

/// Whether the browser reached the daemon over HTTPS (directly or via a TLS proxy such as
/// `tailscale serve`); decides the cookie `Secure` attribute.
pub fn request_is_https(headers: &HeaderMap, public_url: Option<&str>) -> bool {
    let header_str = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    if header_str("x-forwarded-proto") == "https" {
        return true;
    }
    if header_str("forwarded").contains("proto=https") {
        return true;
    }
    if header_str("origin").starts_with("https://") || header_str("referer").starts_with("https://")
    {
        return true;
    }
    // A configured https public URL whose host matches the request's Host.
    let host = header_str("host");
    public_url
        .map(str::trim)
        .and_then(|u| u.strip_prefix("https://"))
        .map(|rest| rest.split('/').next().unwrap_or("").to_ascii_lowercase())
        .is_some_and(|authority| {
            !host.is_empty()
                && (authority == host
                    || authority.split(':').next() == Some(host.split(':').next().unwrap_or("")))
        })
}

fn is_https(manager: &SessionManager, headers: &HeaderMap) -> bool {
    request_is_https(headers, manager.remote().config().public_url.as_deref())
}

fn user_agent(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
}

fn no_store(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

fn with_cookie(mut resp: Response, cookie: &str) -> Response {
    if let Ok(val) = HeaderValue::from_str(cookie) {
        resp.headers_mut().append(header::SET_COOKIE, val);
    }
    resp
}

fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    no_store((status, Json(json!({ "error": code, "message": message }))).into_response())
}

/// Splits `token=` out of a raw query; returns the token and the remaining query.
fn split_token_query(raw: &str) -> (Option<String>, String) {
    let mut token = None;
    let mut rest = Vec::new();
    for pair in raw.split('&').filter(|p| !p.is_empty()) {
        if let Some(val) = pair.strip_prefix("token=") {
            let decoded = percent_decode(val);
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                token = Some(trimmed.to_owned());
            }
        } else if !pair.starts_with("auth_error=") {
            rest.push(pair);
        }
    }
    (token, rest.join("&"))
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn redirect(location: &str) -> Response {
    let mut resp = StatusCode::SEE_OTHER.into_response();
    if let Ok(val) = HeaderValue::from_str(location) {
        resp.headers_mut().insert(header::LOCATION, val);
    }
    no_store(resp)
}

/// Middleware on the Web PWA routes: `GET /?token=<daemon token>` becomes a session
/// cookie plus a redirect to the same URL without the token, so the token never stays
/// in the address bar, history, or bookmarks. A wrong token redirects to
/// `/?auth_error=invalid_token`, which the PWA explains.
pub(crate) async fn token_exchange_middleware(
    State(manager): State<Arc<SessionManager>>,
    req: Request,
    next: Next,
) -> Response {
    if req.method() != Method::GET || req.uri().path() != "/" {
        return next.run(req).await;
    }
    let Some(raw_query) = req.uri().query().map(str::to_owned) else {
        return next.run(req).await;
    };
    let (Some(token), rest) = split_token_query(&raw_query) else {
        return next.run(req).await;
    };
    let headers = req.headers();
    let expected = manager.auth_token();
    if !server::constant_time_eq(token.as_bytes(), expected.as_bytes()) {
        warn!("rejected Web PWA login with an invalid daemon auth token");
        let sep = if rest.is_empty() { "" } else { "&" };
        return redirect(&format!("/?{rest}{sep}auth_error=invalid_token"));
    }
    let remote = manager.remote();
    let (cookie, session) = remote.create_session(WebSessionOrigin::Token, user_agent(headers));
    info!(session = %session.id, device = %session.label, "Web PWA signed in with the daemon token");
    manager.record_audit(
        None,
        None,
        "web_login",
        &format!(
            "{} signed in with the daemon token (session {})",
            session.label, session.id
        ),
    );
    let location = if rest.is_empty() {
        "/".to_owned()
    } else {
        format!("/?{rest}")
    };
    let secure = is_https(&manager, headers);
    with_cookie(
        redirect(&location),
        &session_cookie(&cookie, secure, remote.session_ttl_days()),
    )
}

/// `GET /auth/status`: tells the PWA whether it must sign in, and slides the cookie.
pub(crate) async fn auth_status_handler(
    State(manager): State<Arc<SessionManager>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    headers: HeaderMap,
) -> Response {
    let required = server::daemon_auth_required(&manager, peer, &headers);
    let remote = manager.remote();
    let session = remote.session_from_headers(&headers);
    let bearer_ok = server::bearer_token_matches(&manager, &headers);
    let method = if session.is_some() {
        Some("session")
    } else if bearer_ok {
        Some("token")
    } else if !required {
        Some("loopback")
    } else {
        None
    };
    let body = json!({
        "auth_required": required,
        "authenticated": method.is_some(),
        "method": method,
        "session": session.as_ref().map(|s| json!({
            "id": s.id,
            "label": s.label,
            "expires_at": s.expires_at,
        })),
    });
    let mut resp = no_store(Json(body).into_response());
    if let (Some(cookie), Some(_)) = (session_cookie_value(&headers), session.as_ref()) {
        let secure = is_https(&manager, &headers);
        resp = with_cookie(
            resp,
            &session_cookie(&cookie, secure, remote.session_ttl_days()),
        );
    } else if session_cookie_value(&headers).is_some() {
        // Stale cookie (expired or revoked): delete it.
        resp = with_cookie(resp, &clear_session_cookie(is_https(&manager, &headers)));
    }
    resp
}

#[derive(Debug, Deserialize)]
pub struct PairRequest {
    code: String,
}

/// `POST /auth/pair`: exchanges a one-time pairing code for a session cookie.
pub(crate) async fn pair_handler(
    State(manager): State<Arc<SessionManager>>,
    headers: HeaderMap,
    Json(req): Json<PairRequest>,
) -> Response {
    if let Err(msg) = server::validate_origin_header(&headers, false) {
        return json_error(StatusCode::FORBIDDEN, "forbidden", msg);
    }
    let remote = manager.remote();
    if let Err(err) = remote.redeem_pairing(&req.code) {
        warn!(reason = err.code(), "rejected Web PWA pairing code");
        let status = match err {
            super::pairing::PairingError::Invalid => StatusCode::UNAUTHORIZED,
            super::pairing::PairingError::Expired => StatusCode::GONE,
            super::pairing::PairingError::Locked => StatusCode::TOO_MANY_REQUESTS,
        };
        return json_error(status, err.code(), err.message());
    }
    let (cookie, session) = remote.create_session(WebSessionOrigin::Pairing, user_agent(&headers));
    info!(session = %session.id, device = %session.label, "Web PWA paired");
    manager.record_audit(
        None,
        None,
        "web_pair",
        &format!(
            "{} paired with a one-time code (session {})",
            session.label, session.id
        ),
    );
    let resp = no_store(
        Json(json!({
            "ok": true,
            "session": { "id": session.id, "label": session.label, "expires_at": session.expires_at },
        }))
        .into_response(),
    );
    let secure = is_https(&manager, &headers);
    with_cookie(
        resp,
        &session_cookie(&cookie, secure, remote.session_ttl_days()),
    )
}

/// `POST /auth/logout`: signs this browser out (revokes its session).
pub(crate) async fn logout_handler(
    State(manager): State<Arc<SessionManager>>,
    headers: HeaderMap,
) -> Response {
    if let Err(msg) = server::validate_origin_header(&headers, false) {
        return json_error(StatusCode::FORBIDDEN, "forbidden", msg);
    }
    let remote = manager.remote();
    let revoked = remote
        .session_from_headers(&headers)
        .map(|s| remote.revoke(&s.id))
        .unwrap_or_default();
    let resp = no_store(Json(json!({ "ok": true, "revoked": revoked })).into_response());
    with_cookie(resp, &clear_session_cookie(is_https(&manager, &headers)))
}

fn require_auth(
    manager: &SessionManager,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
) -> Result<Option<String>, Response> {
    server::check_daemon_http_security(manager, peer, headers, None)
        .map_err(|(status, msg)| json_error(status, "unauthorized", msg))
}

/// `GET /push/config`: VAPID public key for `PushManager.subscribe`.
pub(crate) async fn push_config_handler(
    State(manager): State<Arc<SessionManager>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = require_auth(&manager, peer, &headers) {
        return resp;
    }
    let cfg = manager.notification_config().await;
    let key = manager.remote().vapid_public_key();
    no_store(
        Json(json!({
            "enabled": cfg.web_push && key.is_some(),
            "public_key": key,
        }))
        .into_response(),
    )
}

#[derive(Debug, Deserialize)]
pub struct SubscriptionKeys {
    p256dh: String,
    auth: String,
}

#[derive(Debug, Deserialize)]
pub struct SubscribeRequest {
    endpoint: String,
    keys: SubscriptionKeys,
}

/// `POST /push/subscribe`: stores this browser's push subscription.
pub(crate) async fn push_subscribe_handler(
    State(manager): State<Arc<SessionManager>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    headers: HeaderMap,
    Json(req): Json<SubscribeRequest>,
) -> Response {
    let session_id = match require_auth(&manager, peer, &headers) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let session_id = session_id.or_else(|| {
        manager
            .remote()
            .session_from_headers(&headers)
            .map(|s| s.id)
    });
    match manager.remote().add_subscription(
        &req.endpoint,
        &req.keys.p256dh,
        &req.keys.auth,
        session_id,
    ) {
        Ok(()) => {
            manager.record_audit(None, None, "push_subscribe", "a browser enabled Web Push");
            no_store(Json(json!({ "ok": true })).into_response())
        }
        Err(err) => json_error(
            StatusCode::BAD_REQUEST,
            "invalid_subscription",
            &err.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct UnsubscribeRequest {
    endpoint: String,
}

/// `POST /push/unsubscribe`: forgets a push subscription.
pub(crate) async fn push_unsubscribe_handler(
    State(manager): State<Arc<SessionManager>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    headers: HeaderMap,
    Json(req): Json<UnsubscribeRequest>,
) -> Response {
    if let Err(resp) = require_auth(&manager, peer, &headers) {
        return resp;
    }
    let removed = manager.remote().remove_subscription(&req.endpoint);
    no_store(Json(json!({ "ok": true, "removed": removed })).into_response())
}

/// `POST /push/action/{token}`: answers a pending permission prompt from a notification
/// button. The signed token names the session, prompt and decision; it works once and
/// expires after an hour. The daemon auth token is not needed (nor accepted instead).
pub(crate) async fn push_action_handler(
    State(manager): State<Arc<SessionManager>>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(msg) = server::validate_origin_header(&headers, false) {
        return json_error(StatusCode::FORBIDDEN, "forbidden", msg);
    }
    let claims = match manager.remote().redeem_action(&token) {
        Ok(c) => c,
        Err(err) => {
            warn!(reason = err.message(), "rejected notification action");
            let status = match err {
                super::action::ActionTokenError::Expired => StatusCode::GONE,
                super::action::ActionTokenError::AlreadyUsed => StatusCode::CONFLICT,
                _ => StatusCode::UNAUTHORIZED,
            };
            return json_error(status, "invalid_action", err.message());
        }
    };
    let behavior = match claims.decision {
        ActionDecision::Allow => PermissionBehavior::AllowOnce,
        ActionDecision::Deny => PermissionBehavior::Reject {
            reason: Some("Denied from a phone notification".to_owned()),
        },
    };
    match manager
        .respond_permission(claims.session_id, &claims.request_id, behavior)
        .await
    {
        Ok(()) => {
            manager.record_audit(
                None,
                Some(claims.session_id),
                "notification_action",
                &format!(
                    "{} prompt `{}` from a notification",
                    if claims.decision == ActionDecision::Allow {
                        "allowed"
                    } else {
                        "denied"
                    },
                    claims.request_id
                ),
            );
            no_store(
                Json(json!({
                    "ok": true,
                    "decision": claims.decision.as_str(),
                    "session_id": claims.session_id,
                    "at": Utc::now(),
                }))
                .into_response(),
            )
        }
        Err(err) => json_error(
            StatusCode::NOT_FOUND,
            "prompt_not_pending",
            &format!("The prompt is no longer waiting for an answer ({err})."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_split_out_of_the_query() {
        let (tok, rest) = split_token_query("token=abc%2Bdef&session=123&auth_error=x");
        assert_eq!(tok.as_deref(), Some("abc+def"));
        assert_eq!(rest, "session=123");
        let (tok, rest) = split_token_query("session=1");
        assert!(tok.is_none());
        assert_eq!(rest, "session=1");
        assert_eq!(percent_decode("a%2"), "a%2");
    }

    #[test]
    fn https_detection_covers_proxies_and_public_url() {
        let mut h = HeaderMap::new();
        assert!(!request_is_https(&h, None));
        h.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert!(request_is_https(&h, None));

        let mut h = HeaderMap::new();
        h.insert(
            header::HOST,
            HeaderValue::from_static("box.example-tailnet.ts.net"),
        );
        assert!(request_is_https(
            &h,
            Some("https://box.example-tailnet.ts.net")
        ));
        assert!(!request_is_https(&h, Some("https://other.example")));
        assert!(!request_is_https(
            &h,
            Some("http://box.example-tailnet.ts.net")
        ));

        let mut h = HeaderMap::new();
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://box.example"),
        );
        assert!(request_is_https(&h, None));
    }
}
