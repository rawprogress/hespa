//! HTTP flow tests: `?token=` → cookie exchange, `/auth/status`, cookie auth on daemon
//! endpoints, revocation, pairing-code exchange, push subscription and action tokens.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use hespa_engine::replay::ReplayEngineFactory;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use super::action::ActionDecision;
use crate::db::Store;
use crate::manager::SessionManager;
use crate::server::build_router_with_web;

const REMOTE_HOST: &str = "box.example-tailnet.ts.net:7420";

fn setup() -> (tempfile::TempDir, Arc<SessionManager>, Router) {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let mgr = SessionManager::new(
        store,
        Arc::new(ReplayEngineFactory::builtin_fixture()),
        None,
        "test".to_owned(),
    );
    let web = Router::new().route("/", get(|| async { "index" }));
    let app = build_router_with_web(Arc::clone(&mgr), web);
    (tmp, mgr, app)
}

fn get_req(uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method("GET")
        .uri(uri)
        .header(header::HOST, REMOTE_HOST)
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

fn set_cookie(resp: &axum::response::Response) -> Option<String> {
    resp.headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

fn cookie_value(set_cookie: &str) -> String {
    set_cookie
        .split(';')
        .next()
        .and_then(|kv| kv.strip_prefix("hespa_session="))
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn token_in_url_is_exchanged_for_an_http_only_cookie_and_removed() {
    let (_tmp, mgr, app) = setup();
    let token = mgr.auth_token();

    // Wrong token: redirect to an explanatory error, keep other parameters, no cookie.
    let bad = app
        .clone()
        .oneshot(
            get_req("/?token=wrong&session=abc")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        bad.headers()[header::LOCATION],
        "/?session=abc&auth_error=invalid_token"
    );
    assert!(set_cookie(&bad).is_none());

    // Right token: session cookie + redirect to the token-free URL.
    let ok = app
        .clone()
        .oneshot(
            get_req(&format!("/?token={token}&session=abc"))
                .header(header::USER_AGENT, "Mozilla/5.0 (iPhone) Safari/604.1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(ok.headers()[header::LOCATION], "/?session=abc");
    assert_eq!(ok.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(ok.headers()[header::REFERRER_POLICY], "no-referrer");
    let cookie = set_cookie(&ok).unwrap();
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));
    assert!(!cookie.contains("Secure"), "plain http must not set Secure");
    let value = cookie_value(&cookie);
    assert!(value.starts_with("hs1."));
    assert!(
        !value.contains(&token),
        "cookie must not carry the auth token"
    );

    // Behind a TLS proxy the cookie is Secure.
    let tls = app
        .clone()
        .oneshot(
            get_req(&format!("/?token={token}"))
                .header("x-forwarded-proto", "https")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(set_cookie(&tls).unwrap().contains("; Secure"));
    assert_eq!(tls.headers()[header::LOCATION], "/");

    // Plain index requests pass through untouched.
    let index = app
        .clone()
        .oneshot(get_req("/?session=abc").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(index.status(), StatusCode::OK);

    assert_eq!(mgr.remote().list_sessions().len(), 2);
    assert_eq!(mgr.remote().list_sessions()[0].origin.as_str(), "token");
}

#[tokio::test]
async fn auth_status_and_cookie_auth_follow_the_session_lifecycle() {
    let (_tmp, mgr, app) = setup();

    let anon = app
        .clone()
        .oneshot(get_req("/auth/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let anon = body_json(anon).await;
    assert_eq!(anon["auth_required"], true);
    assert_eq!(anon["authenticated"], false);

    // Loopback needs no auth.
    let local = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/auth/status")
                .header(header::HOST, "127.0.0.1:7420")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let local = body_json(local).await;
    assert_eq!(local["auth_required"], false);
    assert_eq!(local["method"], "loopback");

    let (cookie, session) = mgr
        .remote()
        .create_session(hespa_proto::WebSessionOrigin::Pairing, None);
    let signed_in = app
        .clone()
        .oneshot(
            get_req("/auth/status")
                .header(header::COOKIE, format!("hespa_session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let refreshed = set_cookie(&signed_in).unwrap();
    assert!(refreshed.contains("Max-Age=2592000"), "{refreshed}");
    let signed_in = body_json(signed_in).await;
    assert_eq!(signed_in["authenticated"], true);
    assert_eq!(signed_in["method"], "session");
    assert_eq!(signed_in["session"]["id"], session.id.as_str());

    // The cookie authenticates daemon endpoints (here: the VAPID config).
    let push_cfg = app
        .clone()
        .oneshot(
            get_req("/push/config")
                .header(header::COOKIE, format!("hespa_session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(push_cfg.status(), StatusCode::OK);
    let push_cfg = body_json(push_cfg).await;
    assert_eq!(push_cfg["enabled"], true);
    assert_eq!(push_cfg["public_key"].as_str().unwrap().len(), 87);

    // Revoked: the cookie stops working and /auth/status deletes it.
    mgr.remote().revoke(&session.id);
    let denied = app
        .clone()
        .oneshot(
            get_req("/push/config")
                .header(header::COOKIE, format!("hespa_session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    let stale = app
        .clone()
        .oneshot(
            get_req("/auth/status")
                .header(header::COOKIE, format!("hespa_session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(set_cookie(&stale).unwrap().contains("Max-Age=0"));
}

fn pair_req(code: &str, origin: Option<&str>) -> Request<Body> {
    let mut b = Request::builder()
        .method("POST")
        .uri("/auth/pair")
        .header(header::HOST, REMOTE_HOST)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(o) = origin {
        b = b.header(header::ORIGIN, o);
    }
    b.body(Body::from(json!({ "code": code }).to_string()))
        .unwrap()
}

#[tokio::test]
async fn pairing_code_is_exchanged_once_for_a_session_cookie() {
    let (_tmp, mgr, app) = setup();
    let pairing = mgr.remote().create_pairing(Some(120)).await;
    assert!(pairing.url.ends_with(&format!("/?pair={}", pairing.code)));
    assert!(!pairing.qr.is_empty());

    // Cross-origin pairing attempts are refused before the code is touched.
    let cross = app
        .clone()
        .oneshot(pair_req(&pairing.code, Some("https://evil.example")))
        .await
        .unwrap();
    assert_eq!(cross.status(), StatusCode::FORBIDDEN);

    let typed = pairing.display_code().to_ascii_lowercase();
    let ok = app
        .clone()
        .oneshot(pair_req(&typed, Some(&format!("http://{REMOTE_HOST}"))))
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let cookie = set_cookie(&ok).unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let sessions = mgr.remote().list_sessions();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].origin.as_str(), "pairing");

    let reused = app
        .clone()
        .oneshot(pair_req(&pairing.code, None))
        .await
        .unwrap();
    assert_eq!(reused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(body_json(reused).await["error"], "invalid_code");
}

#[tokio::test]
async fn push_subscription_requires_auth_and_binds_to_the_session() {
    let (_tmp, mgr, app) = setup();
    let rng = ring::rand::SystemRandom::new();
    let browser =
        ring::agreement::EphemeralPrivateKey::generate(&ring::agreement::ECDH_P256, &rng).unwrap();
    let sub = json!({
        "endpoint": "https://push.example.net/send/abc",
        "keys": {
            "p256dh": super::b64url(browser.compute_public_key().unwrap().as_ref()),
            "auth": super::b64url(&[9u8; 16]),
        }
    });
    let req = |cookie: Option<&str>, body: &Value| {
        let mut b = Request::builder()
            .method("POST")
            .uri("/push/subscribe")
            .header(header::HOST, REMOTE_HOST)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, format!("hespa_session={c}"));
        }
        b.body(Body::from(body.to_string())).unwrap()
    };
    let anon = app.clone().oneshot(req(None, &sub)).await.unwrap();
    assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

    let (cookie, session) = mgr
        .remote()
        .create_session(hespa_proto::WebSessionOrigin::Token, None);
    let ok = app.clone().oneshot(req(Some(&cookie), &sub)).await.unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(mgr.remote().list_sessions()[0].push_subscriptions, 1);

    let mut insecure = sub.clone();
    insecure["endpoint"] = json!("http://push.example.net/send/abc");
    let bad = app
        .clone()
        .oneshot(req(Some(&cookie), &insecure))
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Signing the device out drops its subscription.
    mgr.remote().revoke(&session.id);
    assert_eq!(mgr.remote().push_subscription_count(), 0);
}

#[tokio::test]
async fn action_tokens_are_checked_before_any_prompt_is_touched() {
    let (_tmp, mgr, app) = setup();
    let post = |token: &str| {
        Request::builder()
            .method("POST")
            .uri(format!("/push/action/{token}"))
            .header(header::HOST, REMOTE_HOST)
            .body(Body::empty())
            .unwrap()
    };
    let garbage = app.clone().oneshot(post("a1.bm9wZQ.c2ln")).await.unwrap();
    assert_eq!(garbage.status(), StatusCode::UNAUTHORIZED);

    // The daemon auth token is not an action token.
    let not_action = app.clone().oneshot(post(&mgr.auth_token())).await.unwrap();
    assert_eq!(not_action.status(), StatusCode::UNAUTHORIZED);

    // A valid token for a prompt that is not pending: 404, and the token is spent.
    let token = mgr
        .remote()
        .issue_action(Uuid::new_v4(), "req-1", ActionDecision::Allow);
    let missing = app.clone().oneshot(post(&token)).await.unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let again = app.clone().oneshot(post(&token)).await.unwrap();
    assert_eq!(again.status(), StatusCode::CONFLICT);
}
