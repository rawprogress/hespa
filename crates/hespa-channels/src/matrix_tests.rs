//! Matrix bridge tests against a mock homeserver (axum) and a fake daemon.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use hespa_proto::{ChannelKind, ClientFrame, MatrixConfig, ServerFrame};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::watch;

use super::*;
use crate::chat_core::testkit::{FakeDaemon, WAIT, assistant_text};
use crate::common::route_fixtures;

const ME: &str = "@hespa:example.org";
const ALICE: &str = "@alice:example.org";
const ROOM: &str = "!allowed:example.org";
const DM_ROOM: &str = "!dm:example.org";
const OTHER: &str = "!other:example.org";

// ============================================================================
// Mock homeserver
// ============================================================================

#[derive(Debug, Default)]
struct Hs {
    valid_tokens: HashSet<String>,
    password: String,
    logins: Vec<Value>,
    whoami_calls: usize,
    syncs: VecDeque<Value>,
    sync_queries: Vec<HashMap<String, String>>,
    sent: Vec<(String, Value)>,
    joins: Vec<String>,
    typing: usize,
    rate_limit_sends: usize,
    media: HashMap<String, Vec<u8>>,
    v1_media: bool,
    uploads: Vec<(String, String, usize)>,
    next_token: usize,
    /// `/joined_members` answers per room (room id -> members).
    joined_members: HashMap<String, Vec<String>>,
    joined_member_queries: Vec<String>,
}

type Shared = Arc<Mutex<Hs>>;

fn hs(state: &Shared) -> std::sync::MutexGuard<'_, Hs> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn err(status: StatusCode, errcode: &str, extra: Value) -> Response {
    let mut body = json!({ "errcode": errcode, "error": errcode.to_lowercase() });
    if let (Some(obj), Some(more)) = (body.as_object_mut(), extra.as_object()) {
        for (k, v) in more {
            obj.insert(k.clone(), v.clone());
        }
    }
    (status, axum::Json(body)).into_response()
}

fn authorized(state: &Shared, headers: &HeaderMap) -> bool {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned();
    hs(state).valid_tokens.contains(&token)
}

macro_rules! require_auth {
    ($state:expr, $headers:expr) => {
        if !authorized(&$state, &$headers) {
            return err(StatusCode::UNAUTHORIZED, "M_UNKNOWN_TOKEN", json!({}));
        }
    };
}

async fn whoami(State(state): State<Shared>, headers: HeaderMap) -> Response {
    require_auth!(state, headers);
    hs(&state).whoami_calls += 1;
    axum::Json(json!({ "user_id": ME, "device_id": "DEV1" })).into_response()
}

async fn hs_login(State(state): State<Shared>, axum::Json(body): axum::Json<Value>) -> Response {
    let mut s = hs(&state);
    s.logins.push(body.clone());
    if body["password"].as_str() != Some(s.password.as_str()) {
        return err(StatusCode::FORBIDDEN, "M_FORBIDDEN", json!({}));
    }
    s.next_token += 1;
    let token = format!("tok-{}", s.next_token);
    s.valid_tokens.insert(token.clone());
    let device = body["device_id"].as_str().unwrap_or("NEWDEVICE").to_owned();
    axum::Json(json!({ "user_id": ME, "access_token": token, "device_id": device })).into_response()
}

async fn sync(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    require_auth!(state, headers);
    let next = {
        let mut s = hs(&state);
        s.sync_queries.push(query.clone());
        s.syncs.pop_front()
    };
    match next {
        Some(body) => axum::Json(body).into_response(),
        None => {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let since = query
                .get("since")
                .cloned()
                .unwrap_or_else(|| "s0".to_owned());
            axum::Json(json!({ "next_batch": since })).into_response()
        }
    }
}

async fn send(
    State(state): State<Shared>,
    headers: HeaderMap,
    AxPath((room, _etype, _txn)): AxPath<(String, String, String)>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    require_auth!(state, headers);
    let mut s = hs(&state);
    if s.rate_limit_sends > 0 {
        s.rate_limit_sends -= 1;
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "M_LIMIT_EXCEEDED",
            json!({ "retry_after_ms": 10 }),
        );
    }
    s.sent.push((room, body));
    let id = format!("$evt{}", s.sent.len());
    axum::Json(json!({ "event_id": id })).into_response()
}

async fn joined_members(
    State(state): State<Shared>,
    headers: HeaderMap,
    AxPath(room): AxPath<String>,
) -> Response {
    require_auth!(state, headers);
    let mut s = hs(&state);
    s.joined_member_queries.push(room.clone());
    let members = s.joined_members.get(&room).cloned().unwrap_or_default();
    let joined: serde_json::Map<String, Value> = members
        .into_iter()
        .map(|m| (m, json!({ "display_name": null })))
        .collect();
    axum::Json(json!({ "joined": joined })).into_response()
}

async fn typing(State(state): State<Shared>, headers: HeaderMap) -> Response {
    require_auth!(state, headers);
    hs(&state).typing += 1;
    axum::Json(json!({})).into_response()
}

async fn join(
    State(state): State<Shared>,
    headers: HeaderMap,
    AxPath(room): AxPath<String>,
) -> Response {
    require_auth!(state, headers);
    hs(&state).joins.push(room.clone());
    axum::Json(json!({ "room_id": room })).into_response()
}

async fn media_v1(
    State(state): State<Shared>,
    headers: HeaderMap,
    AxPath((_server, id)): AxPath<(String, String)>,
) -> Response {
    require_auth!(state, headers);
    let s = hs(&state);
    if !s.v1_media {
        return err(StatusCode::NOT_FOUND, "M_UNRECOGNIZED", json!({}));
    }
    match s.media.get(&id) {
        Some(bytes) => bytes.clone().into_response(),
        None => err(StatusCode::NOT_FOUND, "M_NOT_FOUND", json!({})),
    }
}

async fn media_v3(
    State(state): State<Shared>,
    AxPath((_server, id)): AxPath<(String, String)>,
) -> Response {
    match hs(&state).media.get(&id) {
        Some(bytes) => bytes.clone().into_response(),
        None => err(StatusCode::NOT_FOUND, "M_NOT_FOUND", json!({})),
    }
}

async fn upload(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    require_auth!(state, headers);
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let mut s = hs(&state);
    s.uploads.push((
        query.get("filename").cloned().unwrap_or_default(),
        content_type,
        body.len(),
    ));
    axum::Json(json!({ "content_uri": format!("mxc://example.org/up{}", s.uploads.len()) }))
        .into_response()
}

struct MockHs {
    url: String,
    state: Shared,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockHs {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockHs {
    async fn start() -> Self {
        let state: Shared = Arc::new(Mutex::new(Hs {
            password: "hunter2".to_owned(),
            v1_media: true,
            ..Hs::default()
        }));
        hs(&state).valid_tokens.insert("static-token".to_owned());
        let app = Router::new()
            .route("/_matrix/client/v3/account/whoami", get(whoami))
            .route("/_matrix/client/v3/login", post(hs_login))
            .route("/_matrix/client/v3/sync", get(sync))
            .route(
                "/_matrix/client/v3/rooms/{room}/send/{etype}/{txn}",
                put(send),
            )
            .route("/_matrix/client/v3/rooms/{room}/typing/{user}", put(typing))
            .route(
                "/_matrix/client/v3/rooms/{room}/joined_members",
                get(joined_members),
            )
            .route("/_matrix/client/v3/join/{room}", post(join))
            .route(
                "/_matrix/client/v1/media/download/{server}/{id}",
                get(media_v1),
            )
            .route("/_matrix/media/v3/download/{server}/{id}", get(media_v3))
            .route("/_matrix/media/v3/upload", post(upload))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}"),
            state,
            task,
        }
    }

    fn push_sync(&self, body: Value) {
        hs(&self.state).syncs.push_back(body);
    }

    /// Waits until `cond` holds for the mock state.
    async fn wait_for(&self, what: &str, cond: impl Fn(&Hs) -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if cond(&hs(&self.state)) {
                return;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("mock homeserver: timed out waiting for {what}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn sent_to(&self, room: &str) -> Vec<Value> {
        hs(&self.state)
            .sent
            .iter()
            .filter(|(r, _)| r == room)
            .map(|(_, b)| b.clone())
            .collect()
    }
}

fn config(url: &str) -> MatrixConfig {
    MatrixConfig {
        homeserver_url: url.to_owned(),
        user_id: Some(ME.to_owned()),
        access_token_env: None,
        password_env: None,
        device_name: "Hespa test".to_owned(),
        allowed_room_ids: vec![ROOM.to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: true,
        auto_join: true,
    }
}

fn token() -> MatrixSecrets {
    MatrixSecrets {
        access_token: Some("static-token".to_owned()),
        password: None,
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn text_event(id: &str, sender: &str, body: &str) -> Value {
    json!({
        "type": "m.room.message",
        "event_id": id,
        "sender": sender,
        "origin_server_ts": now_ms(),
        // Modern clients list mentioned users; group rooms gate on mentions of the bot.
        "content": { "msgtype": "m.text", "body": body, "m.mentions": { "user_ids": [ME] } }
    })
}

fn joined(next: &str, rooms: Value) -> Value {
    json!({ "next_batch": next, "rooms": { "join": rooms } })
}

fn room_with(events: Vec<Value>, members: u64) -> Value {
    json!({
        "summary": { "m.joined_member_count": members },
        "timeline": { "events": events }
    })
}

struct Running {
    task: tokio::task::JoinHandle<Result<(), ChannelError>>,
    _shutdown: watch::Sender<bool>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn start_bridge(
    daemon: &FakeDaemon,
    tmp: &TempDir,
    config: MatrixConfig,
    secrets: MatrixSecrets,
    routes: Vec<hespa_proto::ChannelRoute>,
    path_env: Option<std::ffi::OsString>,
) -> Running {
    let options = BridgeOptions {
        ws_url: daemon.url.clone(),
        data_dir: tmp.path().to_path_buf(),
        routes,
        collect_debounce_ms: 0,
        voice: crate::chat_core::testkit::test_voice(path_env.as_deref()),
    };
    let (tx, rx) = watch::channel(false);
    let task = tokio::spawn(run_with(options, config, secrets, rx));
    Running {
        task,
        _shutdown: tx,
    }
}

// ============================================================================
// Pure helpers
// ============================================================================

#[test]
fn helpers_parse_mxc_strip_fallbacks_and_render_html() {
    assert_eq!(
        parse_mxc("mxc://example.org/abc123"),
        Some(("example.org", "abc123"))
    );
    assert_eq!(parse_mxc("mxc://example.org/a/b"), None);
    assert_eq!(parse_mxc("https://x/y"), None);
    assert_eq!(
        strip_reply_fallback("> <@a:x> original\n> more\n\nmy answer"),
        "my answer"
    );
    assert_eq!(strip_reply_fallback("plain"), "plain");
    assert_eq!(
        markdown_to_html("Hi **there**"),
        "Hi <strong>there</strong>"
    );
    assert!(markdown_to_html("a\n\nb").contains("<p>b</p>"));
    let escaped = markdown_to_html("<script>alert(1)</script>");
    assert!(!escaped.contains("<script>"), "{escaped}");
    let content = text_content("hello", Some("$evt1"));
    assert_eq!(
        content["m.relates_to"]["m.in_reply_to"]["event_id"],
        "$evt1"
    );
    assert!(text_content("hello", None).get("m.relates_to").is_none());
}

#[test]
fn inbound_events_map_text_media_and_skip_edits_and_notices() {
    let text = inbound_from_event(ROOM, &text_event("$1", ALICE, "  hi  "), false).unwrap();
    assert_eq!(text.text, "hi");
    assert_eq!(text.message_ref.as_deref(), Some("$1"));
    assert_eq!(text.sender.as_deref(), Some(ALICE));

    let reply = json!({
        "type": "m.room.message", "event_id": "$2", "sender": ALICE,
        "content": {
            "msgtype": "m.text", "body": "> <@hespa:example.org> question\n\nallow",
            "m.relates_to": { "m.in_reply_to": { "event_id": "$prompt" } }
        }
    });
    let reply = inbound_from_event(ROOM, &reply, false).unwrap();
    assert_eq!(reply.text, "allow");
    assert_eq!(reply.reply_to_ref.as_deref(), Some("$prompt"));

    let edit = json!({
        "type": "m.room.message", "event_id": "$3", "sender": ALICE,
        "content": { "msgtype": "m.text", "body": "* fixed", "m.relates_to": { "rel_type": "m.replace", "event_id": "$1" } }
    });
    assert!(inbound_from_event(ROOM, &edit, false).is_none());
    let notice = json!({
        "type": "m.room.message", "event_id": "$4", "sender": ALICE,
        "content": { "msgtype": "m.notice", "body": "bot says" }
    });
    assert!(inbound_from_event(ROOM, &notice, false).is_none());

    let image = json!({
        "type": "m.room.message", "event_id": "$5", "sender": ALICE,
        "content": {
            "msgtype": "m.image", "body": "what is this?", "filename": "cat.png",
            "url": "mxc://example.org/cat", "info": { "mimetype": "image/png", "size": 12 }
        }
    });
    let image = inbound_from_event(ROOM, &image, false).unwrap();
    assert_eq!(image.text, "what is this?");
    assert_eq!(
        image.media,
        vec![InboundMedia {
            kind: MediaKind::Image,
            source: "mxc://example.org/cat".to_owned(),
            filename: Some("cat.png".to_owned()),
            mime_type: Some("image/png".to_owned()),
            size: Some(12),
        }]
    );
    let voice = json!({
        "type": "m.room.message", "event_id": "$6", "sender": ALICE,
        "content": { "msgtype": "m.audio", "body": "Voice message", "url": "mxc://example.org/v" }
    });
    let voice = inbound_from_event(ROOM, &voice, true).unwrap();
    assert_eq!(voice.media[0].kind, MediaKind::Audio);
    assert!(voice.text.is_empty());
    assert!(voice.is_dm);
    let encrypted_media = json!({
        "type": "m.room.message", "event_id": "$7", "sender": ALICE,
        "content": { "msgtype": "m.file", "body": "x.pdf", "file": { "url": "mxc://e/x" } }
    });
    assert!(inbound_from_event(ROOM, &encrypted_media, false).is_none());
}

#[test]
fn mentions_of_the_bridge_account_are_detected() {
    let plain = json!({ "content": { "msgtype": "m.text", "body": "lunch?" } });
    assert!(!event_mentions_user(&plain, ME));
    let listed = json!({ "content": { "body": "hi", "m.mentions": { "user_ids": [ME] } } });
    assert!(event_mentions_user(&listed, ME));
    let in_body = json!({ "content": { "body": "@hespa:example.org: status" } });
    assert!(event_mentions_user(&in_body, ME));
    let pill = json!({ "content": {
        "body": "Hespa: status",
        "formatted_body": "<a href=\"https://matrix.to/#/%40hespa%3Aexample.org\">Hespa</a>: status"
    } });
    assert!(event_mentions_user(&pill, ME));
    let other = json!({ "content": { "body": "hi", "m.mentions": { "user_ids": [ALICE] } } });
    assert!(!event_mentions_user(&other, ME));
    assert!(!event_mentions_user(&listed, ""));
}

fn policy(config: &MatrixConfig) -> SyncPolicy {
    SyncPolicy::from_config(ME, config)
}

#[test]
fn invites_are_joined_only_for_allowlisted_rooms_or_allowed_inviters() {
    let mut cfg = config("http://hs");
    cfg.allowed_user_ids = vec![ALICE.to_owned()];
    let invite = |inviter: &str, direct: bool| {
        json!({ "invite_state": { "events": [
            { "type": "m.room.member", "state_key": ME, "sender": inviter,
              "content": { "membership": "invite", "is_direct": direct } }
        ]}})
    };
    let resp = json!({ "next_batch": "s1", "rooms": { "invite": {
        ROOM: invite("@eve:example.org", false),
        DM_ROOM: invite(ALICE, true),
        OTHER: invite("@eve:example.org", true),
    }}});
    let mut rooms = Rooms::default();
    let out = process_sync(&resp, &policy(&cfg), &mut rooms, false, now_ms());
    let mut joins = out.joins.clone();
    joins.sort();
    assert_eq!(joins, vec![ROOM.to_owned(), DM_ROOM.to_owned()]);
    // The inviter's `is_direct` flag decides nothing.
    assert_eq!(rooms.is_one_to_one(DM_ROOM), None);

    cfg.auto_join = false;
    let out = process_sync(&resp, &policy(&cfg), &mut Rooms::default(), false, now_ms());
    assert!(out.joins.is_empty());
}

#[test]
fn sync_skips_history_own_and_old_events_and_detects_dms() {
    let cfg = config("http://hs");
    let mut old = text_event("$old", ALICE, "ancient");
    old["origin_server_ts"] = json!(now_ms() - MAX_EVENT_AGE_MS - 1_000);
    let resp = json!({
        "next_batch": "s1",
        "account_data": { "events": [ { "type": "m.direct", "content": { ALICE: [DM_ROOM] } } ] },
        "rooms": { "join": {
            ROOM: room_with(vec![text_event("$a", ALICE, "hello"), text_event("$b", ME, "mine"), old], 5),
            OTHER: { "state": { "events": [
                { "type": "m.room.member", "state_key": ME, "content": { "membership": "join" } },
                { "type": "m.room.member", "state_key": ALICE, "content": { "membership": "join" } }
            ]}, "timeline": { "events": [] } }
        }}
    });
    let mut rooms = Rooms::default();
    let first = process_sync(&resp, &policy(&cfg), &mut rooms, true, now_ms());
    assert!(
        first.messages.is_empty(),
        "initial sync never answers history"
    );
    // Only the server's count makes a room one-to-one: not `m.direct`, and not membership
    // events the bridge happened to see (they only make a count stale).
    assert_eq!(rooms.is_one_to_one(DM_ROOM), None, "m.direct");
    assert_eq!(rooms.is_one_to_one(OTHER), None, "two member events");
    assert_eq!(rooms.is_one_to_one(ROOM), Some(false));

    let later = process_sync(&resp, &policy(&cfg), &mut rooms, false, now_ms());
    let texts: Vec<&str> = later.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, vec!["hello"]);
    assert!(!later.messages[0].is_dm);
}

#[test]
fn encrypted_rooms_get_one_notice() {
    let cfg = config("http://hs");
    let encrypted = |id: &str| {
        json!({ "type": "m.room.encrypted", "event_id": id, "sender": ALICE,
                "origin_server_ts": now_ms(), "content": { "algorithm": "m.megolm.v1.aes-sha2" } })
    };
    let mut rooms = Rooms::default();
    let first = process_sync(
        &joined(
            "s1",
            json!({ ROOM: room_with(vec![encrypted("$e1"), encrypted("$e2")], 2) }),
        ),
        &policy(&cfg),
        &mut rooms,
        false,
        now_ms(),
    );
    assert_eq!(first.e2ee_notices, vec![ROOM.to_owned()]);
    assert!(first.messages.is_empty());
    let second = process_sync(
        &joined("s2", json!({ ROOM: room_with(vec![encrypted("$e3")], 2) })),
        &policy(&cfg),
        &mut rooms,
        false,
        now_ms(),
    );
    assert!(second.e2ee_notices.is_empty());
}

// ============================================================================
// HTTP: login, rate limits, media
// ============================================================================

#[tokio::test]
async fn token_login_learns_the_user_id() {
    let hs_mock = MockHs::start().await;
    let tmp = TempDir::new().unwrap();
    let api = MatrixApi::new(&hs_mock.url).unwrap();
    let mut cfg = config(&hs_mock.url);
    cfg.user_id = None;
    let user = login(&api, &cfg, &token(), &tmp.path().join("s.json"))
        .await
        .unwrap();
    assert_eq!(user, ME);
    assert_eq!(hs(&hs_mock.state).whoami_calls, 1);
    assert!(hs(&hs_mock.state).logins.is_empty());
    assert!(
        !tmp.path().join("s.json").exists(),
        "configured tokens are not cached"
    );

    let bad = MatrixSecrets {
        access_token: Some("nope".to_owned()),
        password: None,
    };
    let err = login(&api, &cfg, &bad, &tmp.path().join("s.json"))
        .await
        .unwrap_err();
    assert!(is_fatal(&err) && is_unknown_token(&err), "{err}");
}

#[tokio::test]
async fn password_login_is_cached_and_renewed_on_the_same_device() {
    let hs_mock = MockHs::start().await;
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("channels").join("matrix-session.json");
    let cfg = config(&hs_mock.url);
    let secrets = MatrixSecrets {
        access_token: None,
        password: Some("hunter2".to_owned()),
    };
    let api = MatrixApi::new(&hs_mock.url).unwrap();
    assert_eq!(login(&api, &cfg, &secrets, &path).await.unwrap(), ME);
    {
        let s = hs(&hs_mock.state);
        assert_eq!(s.logins.len(), 1);
        let body = &s.logins[0];
        assert_eq!(body["type"], "m.login.password");
        assert_eq!(body["identifier"]["type"], "m.id.user");
        assert_eq!(body["identifier"]["user"], ME);
        assert_eq!(body["initial_device_display_name"], "Hespa test");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let saved: SavedSession = read_json(&path).unwrap();
    assert_eq!(saved.device_id.as_deref(), Some("NEWDEVICE"));

    // Restart: the cached token is reused (no new device).
    let api = MatrixApi::new(&hs_mock.url).unwrap();
    assert_eq!(login(&api, &cfg, &secrets, &path).await.unwrap(), ME);
    assert_eq!(hs(&hs_mock.state).logins.len(), 1);

    // The token expires: a new login on the same device.
    hs(&hs_mock.state).valid_tokens.remove(&saved.access_token);
    let api = MatrixApi::new(&hs_mock.url).unwrap();
    assert_eq!(login(&api, &cfg, &secrets, &path).await.unwrap(), ME);
    {
        let s = hs(&hs_mock.state);
        assert_eq!(s.logins.len(), 2);
        assert_eq!(s.logins[1]["device_id"], "NEWDEVICE");
    }

    // A wrong password is fatal.
    std::fs::remove_file(&path).unwrap();
    let wrong = MatrixSecrets {
        access_token: None,
        password: Some("wrong".to_owned()),
    };
    let api = MatrixApi::new(&hs_mock.url).unwrap();
    let err = login(&api, &cfg, &wrong, &path).await.unwrap_err();
    assert!(is_fatal(&err), "{err}");
}

#[tokio::test]
async fn rate_limits_are_retried_then_surface_as_rate_limited() {
    let hs_mock = MockHs::start().await;
    let api = MatrixApi::new(&hs_mock.url).unwrap();
    api.set_token(Some("static-token".to_owned()));
    hs(&hs_mock.state).rate_limit_sends = 1;
    let id = api
        .send_event(ROOM, &text_content("hi", None))
        .await
        .unwrap();
    assert_eq!(id.as_deref(), Some("$evt1"));
    assert_eq!(hs_mock.sent_to(ROOM).len(), 1);

    hs(&hs_mock.state).rate_limit_sends = 10;
    let err = api
        .send_event(ROOM, &text_content("hi", None))
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            ChannelError::RateLimited {
                service: "Matrix",
                ..
            }
        ),
        "{err}"
    );
    assert!(err.retry_after().is_some());

    let other = api_error(
        StatusCode::FORBIDDEN,
        &json!({ "errcode": "M_FORBIDDEN", "error": "nope" }),
        None,
    );
    assert!(matches!(
        other,
        ChannelError::MatrixApi { ref errcode, ref description } if errcode == "M_FORBIDDEN" && description == "nope"
    ));
}

#[tokio::test]
async fn media_downloads_fall_back_and_uploads_send_files() {
    let hs_mock = MockHs::start().await;
    let tmp = TempDir::new().unwrap();
    let api = MatrixApi::new(&hs_mock.url).unwrap();
    api.set_token(Some("static-token".to_owned()));
    let transport = MatrixTransport::new(api);
    hs(&hs_mock.state)
        .media
        .insert("pic".to_owned(), vec![7; 32]);
    let media = InboundMedia {
        kind: MediaKind::Image,
        source: "mxc://example.org/pic".to_owned(),
        filename: Some("pic.png".to_owned()),
        mime_type: Some("image/png".to_owned()),
        size: Some(32),
    };
    let (path, size) = transport
        .download(media.clone(), tmp.path().to_path_buf())
        .await
        .unwrap();
    assert_eq!(size, 32);
    assert!(path.ends_with("pic.png"));
    hs(&hs_mock.state).v1_media = false;
    let (_, size) = transport
        .download(media, tmp.path().to_path_buf())
        .await
        .unwrap();
    assert_eq!(size, 32, "legacy endpoint fallback");

    let id = transport
        .send_file(
            ROOM.to_owned(),
            None,
            OutboundFile {
                filename: "chart.png".to_owned(),
                mime_type: "image/png".to_owned(),
                bytes: vec![1, 2, 3],
                caption: None,
            },
        )
        .await
        .unwrap();
    assert!(id.is_some());
    let s = hs(&hs_mock.state);
    assert_eq!(
        s.uploads,
        vec![("chart.png".to_owned(), "image/png".to_owned(), 3)]
    );
    let (room, body) = &s.sent[0];
    assert_eq!(room, ROOM);
    assert_eq!(body["msgtype"], "m.image");
    assert_eq!(body["url"], "mxc://example.org/up1");
}

// ============================================================================
// End to end: mock homeserver + fake daemon
// ============================================================================

#[tokio::test]
async fn sync_messages_reach_the_daemon_and_replies_reach_the_room() {
    let hs_mock = MockHs::start().await;
    let (mut daemon, _bot, main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    hs_mock.push_sync(joined(
        "s1",
        json!({ ROOM: room_with(vec![text_event("$hist", ALICE, "old history")], 5) }),
    ));
    hs_mock.push_sync(joined(
        "s2",
        json!({ ROOM: room_with(vec![text_event("$new", ALICE, "hello bot")], 5) }),
    ));
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(&hs_mock.url),
        token(),
        Vec::new(),
        None,
    );

    daemon
        .expect("connected status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.state == hespa_proto::ChannelState::Connected
                    && report.account.as_deref() == Some(ME))
        })
        .await;
    let (session, text, untrusted) = daemon.expect_send_message().await;
    assert_eq!(
        (session, text.as_str(), untrusted),
        (main.id, "hello bot", false)
    );
    {
        let s = hs(&hs_mock.state);
        assert_eq!(
            s.sync_queries[0].get("timeout").map(String::as_str),
            Some("0")
        );
        assert!(!s.sync_queries[0].contains_key("since"));
        assert_eq!(
            s.sync_queries[1].get("since").map(String::as_str),
            Some("s1")
        );
        assert!(s.sync_queries[0].contains_key("filter"));
    }

    daemon.push(ServerFrame::Event {
        event: assistant_text(main.id, 1, "Hello **Alice**"),
    });
    hs_mock
        .wait_for("reply", |s| {
            s.sent
                .iter()
                .any(|(r, b)| r == ROOM && b["body"] == "Hello **Alice**")
        })
        .await;
    let reply = hs_mock
        .sent_to(ROOM)
        .into_iter()
        .find(|b| b["body"] == "Hello **Alice**")
        .unwrap();
    assert_eq!(reply["msgtype"], "m.text");
    assert_eq!(reply["formatted_body"], "Hello <strong>Alice</strong>");
    assert!(hs(&hs_mock.state).typing >= 1);

    let saved: SyncFile = read_json(&tmp.path().join("channels").join("matrix-sync.json")).unwrap();
    assert!(matches!(saved.next_batch.as_deref(), Some("s1" | "s2")));
    assert_eq!(saved.user_id, ME);
}

#[tokio::test]
async fn strangers_are_ignored_and_unknown_dms_get_a_pairing_code() {
    let hs_mock = MockHs::start().await;
    let (mut daemon, _bot, _main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    hs_mock.push_sync(json!({ "next_batch": "s1" }));
    hs_mock.push_sync(joined(
        "s2",
        json!({
            OTHER: room_with(vec![text_event("$x", ALICE, "let me in")], 4),
            DM_ROOM: room_with(vec![text_event("$y", ALICE, "hi bot")], 2),
        }),
    ));
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(&hs_mock.url),
        token(),
        Vec::new(),
        None,
    );

    let pairing = daemon
        .expect("pairing request", |f| {
            matches!(f, ClientFrame::CreatePairingCode { .. })
        })
        .await;
    assert!(matches!(
        pairing,
        ClientFrame::CreatePairingCode { channel: ChannelKind::Matrix, ref external_id, .. } if external_id == DM_ROOM
    ));
    let code: hespa_proto::ChannelPairingCode = serde_json::from_value(json!({
        "code": "PAIR42", "channel": "matrix", "external_id": DM_ROOM, "display_name": "x",
        "created_at": "2026-12-10T00:00:00Z", "expires_at": "2026-12-10T01:00:00Z"
    }))
    .unwrap();
    daemon.push(ServerFrame::PairingCodes { codes: vec![code] });
    hs_mock
        .wait_for("pairing reply", |s| {
            s.sent.iter().any(|(r, b)| {
                r == DM_ROOM && b["body"].as_str().is_some_and(|t| t.contains("PAIR42"))
            })
        })
        .await;
    assert!(hs_mock.sent_to(OTHER).is_empty());
    let frames = daemon.drain();
    assert!(
        !frames
            .iter()
            .any(|f| matches!(f, ClientFrame::SendMessage { .. })),
        "{frames:?}"
    );
}

const MALLORY: &str = "@mallory:example.org";

/// Messages the fake daemon received, as (session text) pairs.
fn sent_texts(frames: &[ClientFrame]) -> Vec<String> {
    frames
        .iter()
        .filter_map(|f| match f {
            ClientFrame::SendMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn allowlisted_rooms_always_check_allowed_user_ids() {
    let hs_mock = MockHs::start().await;
    let (mut daemon, _bot, _main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let mut cfg = config(&hs_mock.url);
    cfg.allowed_user_ids = vec![ALICE.to_owned()];
    hs_mock.push_sync(json!({ "next_batch": "s1" }));
    // A two-member allowlisted room (also listed in `m.direct`) is still a shared room.
    hs_mock.push_sync(json!({
        "next_batch": "s2",
        "account_data": { "events": [ { "type": "m.direct", "content": { MALLORY: [ROOM] } } ] },
        "rooms": { "join": {
            ROOM: room_with(vec![text_event("$m", MALLORY, "from mallory")], 2)
        }}
    }));
    hs_mock.push_sync(joined(
        "s3",
        json!({ ROOM: room_with(vec![text_event("$a", ALICE, "from alice")], 2) }),
    ));
    let _bridge = start_bridge(&daemon, &tmp, cfg, token(), Vec::new(), None);
    daemon
        .expect(
            "alice's message",
            |f| matches!(f, ClientFrame::SendMessage { text, .. } if text.contains("from alice")),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let texts = sent_texts(&daemon.drain());
    assert!(
        !texts.iter().any(|t| t.contains("from mallory")),
        "{texts:?}"
    );
}

#[tokio::test]
async fn group_rooms_forward_only_messages_that_mention_the_bot() {
    let hs_mock = MockHs::start().await;
    let (mut daemon, _bot, _main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let chatter = json!({
        "type": "m.room.message", "event_id": "$c", "sender": ALICE,
        "origin_server_ts": now_ms(),
        "content": { "msgtype": "m.text", "body": "lunch at noon?" }
    });
    hs_mock.push_sync(json!({ "next_batch": "s1" }));
    hs_mock.push_sync(joined(
        "s2",
        json!({ ROOM: room_with(vec![chatter, text_event("$m", ALICE, "@hespa:example.org: run the tests")], 5) }),
    ));
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(&hs_mock.url),
        token(),
        Vec::new(),
        None,
    );
    daemon
        .expect(
            "the mention",
            |f| matches!(f, ClientFrame::SendMessage { text, .. } if text == "run the tests"),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let texts = sent_texts(&daemon.drain());
    assert!(!texts.iter().any(|t| t.contains("lunch")), "{texts:?}");
}

#[tokio::test]
async fn paired_dm_rooms_admit_only_the_pinned_user_across_restarts() {
    let hs_mock = MockHs::start().await;
    let (mut daemon, _bot, _main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    // After a restart the sync has no member summary: the bridge asks the server.
    hs(&hs_mock.state)
        .joined_members
        .insert(DM_ROOM.to_owned(), vec![ME.to_owned(), ALICE.to_owned()]);
    hs_mock.push_sync(json!({ "next_batch": "s1" }));
    hs_mock.push_sync(json!({ "next_batch": "s2", "rooms": { "join": { DM_ROOM: {
        "timeline": { "events": [ text_event("$y", ALICE, "hi bot") ] }
    }}}}));
    let bridge = start_bridge(
        &daemon,
        &tmp,
        config(&hs_mock.url),
        token(),
        Vec::new(),
        None,
    );
    daemon
        .expect("pairing request", |f| {
            matches!(f, ClientFrame::CreatePairingCode { external_id, .. } if external_id == DM_ROOM)
        })
        .await;
    assert_eq!(
        hs(&hs_mock.state).joined_member_queries,
        vec![DM_ROOM.to_owned()]
    );
    daemon.push(ServerFrame::PairingResolved {
        code: "PAIR42".to_owned(),
        approved: true,
        channel: ChannelKind::Matrix,
        external_id: DM_ROOM.to_owned(),
        persisted: true,
        persist_error: None,
    });
    hs_mock
        .wait_for("approval notice", |s| {
            s.sent.iter().any(|(r, b)| {
                r == DM_ROOM && b["body"].as_str().is_some_and(|t| t.contains("approved"))
            })
        })
        .await;
    drop(bridge);
    daemon.drain();

    // Restart with the room in the config allowlist (as the approval saved it). Mallory
    // joins with a second account, so the room even shows two members again.
    let mut cfg = config(&hs_mock.url);
    cfg.allowed_room_ids.push(DM_ROOM.to_owned());
    hs_mock.push_sync(json!({ "next_batch": "s3", "rooms": { "join": { DM_ROOM: {
        "state": { "events": [
            { "type": "m.room.member", "state_key": MALLORY, "content": { "membership": "join" } }
        ]},
        "timeline": { "events": [ text_event("$m", MALLORY, "from mallory") ] }
    }}}}));
    hs_mock.push_sync(joined(
        "s4",
        json!({ DM_ROOM: room_with(vec![text_event("$a", ALICE, "from alice")], 3) }),
    ));
    let _bridge = start_bridge(&daemon, &tmp, cfg, token(), Vec::new(), None);
    daemon
        .expect(
            "alice's message",
            |f| matches!(f, ClientFrame::SendMessage { text, .. } if text.contains("from alice")),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let texts = sent_texts(&daemon.drain());
    assert!(
        !texts.iter().any(|t| t.contains("from mallory")),
        "{texts:?}"
    );
    let pins: DmPins = read_json(&Paths::new(tmp.path()).pins).unwrap();
    assert_eq!(pins.get(DM_ROOM), Some(ALICE));
}

#[tokio::test]
async fn deliveries_and_inbox_pushes_follow_the_dm_and_route_rules() {
    let hs_mock = MockHs::start().await;
    let (daemon, bot, _main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let mut cfg = config(&hs_mock.url);
    cfg.allowed_room_ids = vec![ROOM.to_owned(), DM_ROOM.to_owned()];
    hs_mock.push_sync(json!({
        "next_batch": "s1",
        "account_data": { "events": [ { "type": "m.direct", "content": { ALICE: [DM_ROOM] } } ] },
        "rooms": { "join": { ROOM: room_with(vec![], 5), DM_ROOM: room_with(vec![], 2) } }
    }));
    let _bridge = start_bridge(&daemon, &tmp, cfg.clone(), token(), Vec::new(), None);
    hs_mock
        .wait_for("second sync", |s| s.sync_queries.len() >= 2)
        .await;

    daemon.push(ServerFrame::PostfachAdded {
        item: route_fixtures::postfach_item(bot.id),
        push: true,
        priority: hespa_proto::NotifyPriority::Default,
    });
    daemon.push(ServerFrame::ChannelDelivery {
        delivery: route_fixtures::delivery(ChannelKind::Matrix, Some(OTHER), bot.id),
    });
    daemon.push(ServerFrame::ChannelDelivery {
        delivery: route_fixtures::delivery(ChannelKind::Matrix, Some(ROOM), bot.id),
    });
    hs_mock
        .wait_for("inbox push and delivery", |s| s.sent.len() >= 2)
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let dm = hs_mock.sent_to(DM_ROOM);
    assert_eq!(dm.len(), 1);
    assert!(
        dm[0]["body"]
            .as_str()
            .unwrap()
            .contains("Nightly build green")
    );
    let room = hs_mock.sent_to(ROOM);
    assert_eq!(room.len(), 1);
    assert!(
        room[0]["body"]
            .as_str()
            .unwrap()
            .contains("Morning briefing")
    );
    assert!(
        hs_mock.sent_to(OTHER).is_empty(),
        "not allowlisted: dropped"
    );
    drop(_bridge);

    // With an inbox route, pushes go to the routed room instead of the DM.
    let hs2 = MockHs::start().await;
    let (daemon2, bot2, _) = FakeDaemon::start("coder").await;
    let tmp2 = TempDir::new().unwrap();
    let mut cfg2 = cfg;
    cfg2.homeserver_url = hs2.url.clone();
    hs2.push_sync(json!({
        "next_batch": "s1",
        "account_data": { "events": [ { "type": "m.direct", "content": { ALICE: [DM_ROOM] } } ] }
    }));
    let routes = vec![route_fixtures::route(
        ChannelKind::Matrix,
        ROOM,
        None,
        None,
        None,
        true,
    )];
    let _bridge2 = start_bridge(&daemon2, &tmp2, cfg2, token(), routes, None);
    hs2.wait_for("second sync", |s| s.sync_queries.len() >= 2)
        .await;
    daemon2.push(ServerFrame::PostfachAdded {
        item: route_fixtures::postfach_item(bot2.id),
        push: true,
        priority: hespa_proto::NotifyPriority::Default,
    });
    hs2.wait_for("routed inbox push", |s| !s.sent.is_empty())
        .await;
    assert_eq!(hs2.sent_to(ROOM).len(), 1);
    assert!(hs2.sent_to(DM_ROOM).is_empty());
}

#[tokio::test]
async fn voice_messages_are_transcribed_with_whisper_from_path() {
    let hs_mock = MockHs::start().await;
    let (mut daemon, _bot, main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let bin = TempDir::new().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = bin.path().join("whisper");
        std::fs::write(&script, "#!/bin/sh\necho \"please run the tests\"\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    hs(&hs_mock.state)
        .media
        .insert("voice1".to_owned(), b"OggS fake".to_vec());
    hs_mock.push_sync(json!({ "next_batch": "s1" }));
    hs_mock.push_sync(joined(
        "s2",
        json!({ ROOM: room_with(vec![json!({
            "type": "m.room.message", "event_id": "$v", "sender": ALICE,
            "origin_server_ts": now_ms(),
            "content": { "msgtype": "m.audio", "body": "Voice message",
                         "url": "mxc://example.org/voice1",
                         "info": { "mimetype": "audio/ogg", "size": 9 },
                         "org.matrix.msc3245.voice": {},
                         "m.mentions": { "user_ids": [ME] } }
        })], 5) }),
    ));
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(&hs_mock.url),
        token(),
        Vec::new(),
        Some(bin.path().as_os_str().to_owned()),
    );
    #[cfg(unix)]
    {
        let (session, text, _) = daemon.expect_send_message().await;
        assert_eq!(session, main.id);
        assert_eq!(text, "please run the tests");
    }
    #[cfg(not(unix))]
    {
        let _ = (&mut daemon, main);
    }
}

#[tokio::test]
async fn missing_credentials_fail_fast() {
    let tmp = TempDir::new().unwrap();
    let (daemon, _, _) = FakeDaemon::start("coder").await;
    let mut running = start_bridge(
        &daemon,
        &tmp,
        config("https://matrix.example.org"),
        MatrixSecrets::default(),
        Vec::new(),
        None,
    );
    let result = tokio::time::timeout(WAIT, &mut running.task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ChannelError::Config(_))));
    let mut cfg = config("not a url");
    cfg.user_id = None;
    assert!(MatrixApi::new(&cfg.homeserver_url).is_err());
}

#[test]
fn plain_http_is_only_accepted_for_loopback_homeservers() {
    for ok in [
        "https://matrix.example.org",
        "http://127.0.0.1:8008",
        "http://localhost:6167/",
        "http://[::1]:8008",
        "http://127.10.0.1",
    ] {
        assert!(MatrixApi::new(ok).is_ok(), "{ok}");
    }
    for bad in [
        "http://matrix.example.org",
        "http://192.168.1.10:8008",
        "http://localhost.evil.example",
        "http://[::ffff:8.8.8.8]",
    ] {
        let err = MatrixApi::new(bad)
            .err()
            .unwrap_or_else(|| panic!("{bad} accepted"));
        assert!(
            matches!(err, ChannelError::Config(ref m) if m.contains("https://")),
            "{bad}: {err:?}"
        );
    }
}
