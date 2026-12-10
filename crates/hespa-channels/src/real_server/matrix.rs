//! Matrix bridge against a real homeserver (Conduit).

use hespa_proto::{ChannelKind, ChannelState, ClientFrame, MatrixConfig, ServerFrame};
use reqwest::Method;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::watch;

use super::{REAL_WAIT, Runtime, eventually, image};
use crate::chat_core::testkit::{FakeDaemon, assistant_text};
use crate::{BridgeOptions, ChannelError, MatrixSecrets};

const IMAGE: &str = "docker.io/matrixconduit/matrix-conduit:v0.10.18";
const SERVER: &str = "hespa.test";
const PORT: u16 = 6167;

/// A Client-Server API user acting as a human on the homeserver.
struct User {
    http: reqwest::Client,
    base: String,
    token: String,
    id: String,
}

impl User {
    async fn register(base: &str, name: &str) -> Self {
        let http = reqwest::Client::new();
        let body: Value = http
            .post(format!("{base}/_matrix/client/v3/register"))
            .json(&json!({
                "username": name,
                "password": password(name),
                "auth": { "type": "m.login.dummy" },
                "inhibit_login": false,
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let token = body["access_token"]
            .as_str()
            .unwrap_or_else(|| panic!("register {name}: {body}"))
            .to_owned();
        Self {
            http,
            base: base.to_owned(),
            token,
            id: format!("@{name}:{SERVER}"),
        }
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let mut req = self
            .http
            .request(method, format!("{}/_matrix/client/v3{path}", self.base))
            .bearer_auth(&self.token);
        if let Some(body) = body {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let value: Value = resp.json().await.unwrap_or(Value::Null);
        assert!(status.is_success(), "{path}: {status} {value}");
        value
    }

    async fn create_room(&self, body: Value) -> String {
        self.call(Method::POST, "/createRoom", Some(body)).await["room_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn join(&self, room: &str) {
        self.call(
            Method::POST,
            &format!("/join/{}", enc(room)),
            Some(json!({})),
        )
        .await;
    }

    async fn send(&self, room: &str, text: &str) -> String {
        let txn = uuid::Uuid::new_v4().simple().to_string();
        self.call(
            Method::PUT,
            &format!("/rooms/{}/send/m.room.message/{txn}", enc(room)),
            Some(json!({ "msgtype": "m.text", "body": text })),
        )
        .await["event_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn members(&self, room: &str) -> Vec<String> {
        let v = self
            .call(
                Method::GET,
                &format!("/rooms/{}/joined_members", enc(room)),
                None,
            )
            .await;
        v["joined"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// `m.room.message` events from `sender` in `room`, oldest first.
    async fn messages_from(&self, room: &str, sender: &str) -> Vec<Value> {
        let v = self
            .call(
                Method::GET,
                &format!("/rooms/{}/messages?dir=b&limit=50", enc(room)),
                None,
            )
            .await;
        let mut out: Vec<Value> = v["chunk"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["type"] == "m.room.message" && e["sender"] == sender)
            .cloned()
            .collect();
        out.reverse();
        out
    }
}

fn password(name: &str) -> String {
    format!("it-{name}-pw-123")
}

/// Percent-encodes a path segment (room ids contain `!` and `:`).
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

struct Bridge {
    task: tokio::task::JoinHandle<Result<(), ChannelError>>,
    _shutdown: watch::Sender<bool>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn start_bridge(daemon: &FakeDaemon, tmp: &TempDir, config: MatrixConfig) -> Bridge {
    let options = BridgeOptions {
        ws_url: daemon.url.clone(),
        data_dir: tmp.path().to_path_buf(),
        routes: Vec::new(),
        collect_debounce_ms: 0,
        voice: None,
    };
    let secrets = MatrixSecrets {
        access_token: None,
        password: Some(password("hespabot")),
    };
    let (tx, rx) = watch::channel(false);
    Bridge {
        task: tokio::spawn(crate::matrix::run_with(options, config, secrets, rx)),
        _shutdown: tx,
    }
}

async fn expect_connected(daemon: &mut FakeDaemon) {
    daemon
        .expect("matrix connected", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.channel == ChannelKind::Matrix && report.state == ChannelState::Connected)
        })
        .await;
}

/// Waits until `count` messages from `sender` are in `room`; returns them.
async fn wait_messages(user: &User, room: &str, sender: &str, count: usize) -> Vec<Value> {
    eventually(&format!("{count} message(s) from {sender}"), || async {
        let msgs = user.messages_from(room, sender).await;
        (msgs.len() >= count).then_some(msgs)
    })
    .await
}

#[tokio::test]
#[ignore = "real Matrix homeserver in a container: run `make it-channels`"]
async fn it_matrix_conduit_rooms_dms_quotes_and_restart() {
    let Some(runtime) = Runtime::detect("it_matrix").await else {
        return;
    };
    let server = runtime
        .start(
            &image("MATRIX_IMAGE", IMAGE),
            &[PORT],
            &[
                ("CONDUIT_SERVER_NAME", SERVER),
                ("CONDUIT_DATABASE_BACKEND", "rocksdb"),
                ("CONDUIT_DATABASE_PATH", "/tmp"),
                ("CONDUIT_ADDRESS", "0.0.0.0"),
                ("CONDUIT_PORT", "6167"),
                ("CONDUIT_ALLOW_REGISTRATION", "true"),
                ("CONDUIT_ALLOW_FEDERATION", "false"),
                ("CONDUIT_CONFIG", ""),
            ],
            &[],
        )
        .await;
    let base = format!("http://127.0.0.1:{}", server.port(PORT));
    let http = reqwest::Client::new();
    let ready = tokio::time::timeout(REAL_WAIT, async {
        loop {
            if http
                .get(format!("{base}/_matrix/client/versions"))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    })
    .await;
    assert!(
        ready.is_ok(),
        "homeserver did not start:\n{}",
        server.logs().await
    );

    // Accounts: the bot, two allowlisted humans and a member who is not allowed to prompt.
    let bot = User::register(&base, "hespabot").await;
    let alice = User::register(&base, "alice").await;
    let carol = User::register(&base, "carol").await;
    let dave = User::register(&base, "dave").await;
    let group = alice
        .create_room(json!({
            "preset": "private_chat",
            "name": "Ops",
            "invite": [bot.id, carol.id],
        }))
        .await;
    carol.join(&group).await;

    let (mut daemon, _coder, main) = FakeDaemon::start("coder").await;
    daemon.wait = REAL_WAIT;
    let tmp = TempDir::new().unwrap();
    let config = MatrixConfig {
        homeserver_url: base.clone(),
        user_id: Some(bot.id.clone()),
        access_token_env: None,
        password_env: Some("HESPA_IT_UNUSED".to_owned()),
        device_name: "Hespa integration test".to_owned(),
        allowed_room_ids: vec![group.clone()],
        allowed_user_ids: vec![alice.id.clone(), dave.id.clone()],
        default_bot: "coder".to_owned(),
        push_postfach: false,
        auto_join: true,
    };
    let bridge = start_bridge(&daemon, &tmp, config.clone());
    expect_connected(&mut daemon).await;

    // The invite to the allowlisted room is accepted (password login, then /sync + /join).
    eventually("bot joined the group", || async {
        alice.members(&group).await.contains(&bot.id).then_some(())
    })
    .await;

    // A message from the allowlisted user reaches Main; the first reply quotes it with
    // `m.in_reply_to` and is rendered as HTML, the second block is not quoted.
    let question = alice.send(&group, "Is the build green?").await;
    let (session, text, untrusted) = daemon.expect_send_message().await;
    assert_eq!(
        (session, text.as_str(), untrusted),
        (main.id, "Is the build green?", false)
    );
    daemon.push(ServerFrame::Event {
        event: assistant_text(main.id, 1, "Yes, **green** since 09:00."),
    });
    daemon.push(ServerFrame::Event {
        event: assistant_text(main.id, 2, "Anything else?"),
    });
    let replies = wait_messages(&alice, &group, &bot.id, 2).await;
    let first = &replies[0]["content"];
    assert_eq!(first["body"], "Yes, **green** since 09:00.");
    assert_eq!(first["m.relates_to"]["m.in_reply_to"]["event_id"], question);
    assert!(
        first["formatted_body"]
            .as_str()
            .is_some_and(|h| h.contains("<strong>green</strong>")),
        "{first}"
    );
    assert_eq!(replies[1]["content"]["body"], "Anything else?");
    assert!(replies[1]["content"].get("m.relates_to").is_none());

    // A member outside `allowed_user_ids` is ignored in the shared room.
    carol.send(&group, "carol was here").await;
    alice.send(&group, "second question").await;
    let (_, text, _) = daemon.expect_send_message().await;
    assert_eq!(
        text, "second question",
        "carol's message must not be forwarded"
    );

    // DM detection: an `is_direct` invite outside the allowlist is joined (inviter allowed)
    // and answered with a pairing code instead of reaching a bot. A shared room outside the
    // allowlist stays silent.
    let random = alice
        .create_room(json!({ "preset": "private_chat", "invite": [bot.id, carol.id] }))
        .await;
    carol.join(&random).await;
    let dm = alice
        .create_room(json!({
            "preset": "trusted_private_chat",
            "is_direct": true,
            "invite": [bot.id],
        }))
        .await;
    for room in [&random, &dm] {
        eventually("bot joined", || async {
            alice.members(room).await.contains(&bot.id).then_some(())
        })
        .await;
    }
    alice.send(&random, "anyone?").await;
    alice.send(&dm, "hi bot").await;
    let frame = daemon
        .expect("pairing request", |f| {
            matches!(
                f,
                ClientFrame::CreatePairingCode { .. } | ClientFrame::SendMessage { .. }
            )
        })
        .await;
    let ClientFrame::CreatePairingCode {
        channel,
        external_id,
        ..
    } = frame
    else {
        panic!("expected a pairing request, got {frame:?}");
    };
    assert_eq!(
        (channel, external_id.as_str()),
        (ChannelKind::Matrix, dm.as_str())
    );
    let code: hespa_proto::ChannelPairingCode = serde_json::from_value(json!({
        "channel": "matrix",
        "external_id": dm,
        "code": "ABCD2345",
        "display_name": "alice",
        "created_at": "2026-12-10T00:00:00Z",
        "expires_at": "2026-12-10T01:00:00Z",
    }))
    .unwrap();
    daemon.push(ServerFrame::PairingCodes { codes: vec![code] });
    let pairing = wait_messages(&alice, &dm, &bot.id, 1).await;
    assert!(
        pairing[0]["content"]["body"]
            .as_str()
            .is_some_and(|b| b.contains("ABCD2345")),
        "{pairing:?}"
    );
    assert!(alice.messages_from(&random, &bot.id).await.is_empty());

    // The DM is pinned to Alice, who asked for the pairing code. After approval it reaches
    // Main, but another member, even an allowlisted one, cannot act through it.
    daemon.push(ServerFrame::PairingResolved {
        code: "ABCD2345".to_owned(),
        approved: true,
        channel: ChannelKind::Matrix,
        external_id: dm.clone(),
        persisted: false,
        persist_error: None,
    });
    let approved = wait_messages(&alice, &dm, &bot.id, 2).await;
    assert!(
        approved[1]["content"]["body"]
            .as_str()
            .is_some_and(|b| b.contains("Pairing approved")),
        "{approved:?}"
    );
    alice
        .call(
            Method::POST,
            &format!("/rooms/{}/invite", enc(&dm)),
            Some(json!({ "user_id": dave.id })),
        )
        .await;
    dave.join(&dm).await;
    dave.send(&dm, "dave in alice's dm").await;
    alice.send(&dm, "paired now").await;
    let (_, text, _) = daemon.expect_send_message().await;
    assert_eq!(
        text, "paired now",
        "only the user pinned to the DM may act there"
    );

    // Restart: the cached session and sync position are reused, so nothing is answered
    // twice and new messages still arrive.
    drop(bridge);
    let _bridge = start_bridge(&daemon, &tmp, config);
    expect_connected(&mut daemon).await;
    let _ = daemon.drain();
    alice.send(&group, "after restart").await;
    let (_, text, _) = daemon.expect_send_message().await;
    assert_eq!(text, "after restart");
    let session = std::fs::read_to_string(tmp.path().join("channels/matrix-session.json"))
        .expect("password logins are cached");
    assert!(session.contains(&bot.id));
}
