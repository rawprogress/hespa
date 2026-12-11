//! Signal bridge tests: JSON-RPC framing, envelope parsing, a fake `signal-cli` script
//! (stdio mode), a mock `signal-cli daemon --http` (axum, RPC + SSE) and the fake daemon.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::ffi::OsString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Query, State};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use hespa_proto::{ChannelKind, ChannelState, ClientFrame, ServerFrame, SignalConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, watch};

use super::*;
use crate::chat_core::testkit::{FakeDaemon, WAIT, assistant_text};

const ME: &str = "+15550001111";
const ALICE: &str = "+15550002222";
const ALICE_UUID: &str = "a1b2c3d4-0000-4000-8000-000000000001";
const BOB: &str = "+15550003333";
const STRANGER: &str = "+15550009999";
const STRANGER_UUID: &str = "a1b2c3d4-0000-4000-8000-015550009999";
const GROUP: &str = "R3JvdXBPbmU=";
const OTHER_GROUP: &str = "R3JvdXBUd28=";

fn fast_timing() -> Timing {
    Timing {
        backoff: vec![Duration::from_millis(50), Duration::from_millis(100)],
        call_timeout: Duration::from_secs(5),
        stable_after: Duration::from_secs(60),
    }
}

fn config(http_url: Option<&str>) -> SignalConfig {
    SignalConfig {
        account: ME.to_owned(),
        cli_path: None,
        http_url: http_url.map(str::to_owned),
        allowed_chat_ids: vec![ALICE.to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: true,
    }
}

fn ctx() -> ParseCtx {
    ParseCtx {
        account: ME.to_owned(),
        uuid_chats: HashSet::new(),
        number_ids: [ALICE.to_owned(), BOB.to_owned()].into_iter().collect(),
    }
}

fn envelope(from: &str, ts: i64, data: Value) -> Value {
    json!({
        "account": ME,
        "envelope": {
            "source": from,
            "sourceNumber": from,
            "sourceUuid": uuid_of(from),
            "sourceName": "Alice",
            "sourceDevice": 1,
            "timestamp": ts,
            "dataMessage": data,
        }
    })
}

/// The test account (ACI) behind a number.
fn uuid_of(number: &str) -> String {
    if number == ALICE {
        return ALICE_UUID.to_owned();
    }
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    format!(
        "a1b2c3d4-0000-4000-8000-{:0>12}",
        &digits[digits.len().saturating_sub(12)..]
    )
}

fn dm(from: &str, ts: i64, text: &str) -> Value {
    envelope(
        from,
        ts,
        json!({ "timestamp": ts, "message": text, "expiresInSeconds": 0, "viewOnce": false }),
    )
}

/// A group message that mentions the bridge's account (group chats gate on mentions).
fn group_msg(from: &str, group: &str, ts: i64, text: &str) -> Value {
    envelope(
        from,
        ts,
        json!({
            "timestamp": ts, "message": format!("\u{FFFC} {text}"),
            "mentions": [{ "start": 0, "length": 1, "number": ME }],
            "groupInfo": { "groupId": group, "groupName": "Team", "type": "DELIVER" }
        }),
    )
}

// ============================================================================
// Pure helpers
// ============================================================================

#[test]
fn ids_numbers_and_allowlists_are_normalized() {
    assert_eq!(normalize_number(" +49 151 123-45.6 "), "+49151123456");
    assert_eq!(normalize_number("(030) 1234"), "0301234");
    assert_eq!(normalize_chat_id(ALICE_UUID), ALICE_UUID);
    assert_eq!(normalize_chat_id(" group.abc+/= "), "group.abc+/=");
    assert!(!looks_like_number("+49+1"));
    assert!(!looks_like_number(ALICE_UUID));
    // A UUID made of digits only is still a UUID, not a number to strip.
    let digits_uuid = "12345678-1234-1234-1234-123456789012";
    assert!(!looks_like_number(digits_uuid));
    assert_eq!(normalize_chat_id(digits_uuid), digits_uuid);
    assert_eq!(
        HttpEndpoints::new("http://user:secret@127.0.0.1:8080/", ME)
            .unwrap()
            .base,
        "http://127.0.0.1:8080"
    );
    let ep = HttpEndpoints::new("http://127.0.0.1:8080", ME).unwrap();
    assert_eq!(ep.rpc.as_str(), "http://127.0.0.1:8080/api/v1/rpc");
    assert_eq!(
        ep.events.as_str(),
        "http://127.0.0.1:8080/api/v1/events?account=%2B15550001111"
    );

    let (rpc, _rx) = StdioRpc::new(Duration::from_secs(1));
    let t = SignalTransport {
        rpc: Rpc::Stdio(rpc),
        account: ME.to_owned(),
        outbound_dir: PathBuf::from("/nonexistent"),
    };
    let allow = vec![
        "+1 555 000-2222".to_owned(),
        ALICE_UUID.to_owned(),
        format!("group.{GROUP}"),
    ];
    assert!(t.chat_allowed(ALICE, &allow));
    assert!(t.chat_allowed("+1-555-000-2222", &allow));
    assert!(t.chat_allowed(ALICE_UUID, &allow));
    assert!(!t.chat_allowed(&ALICE_UUID.to_uppercase(), &allow));
    assert!(t.chat_allowed(&format!("group.{GROUP}"), &allow));
    assert!(!t.chat_allowed(&format!("group.{OTHER_GROUP}"), &allow));
    assert!(!t.chat_allowed(BOB, &allow));
    assert!(!t.chat_allowed("  ", &allow));
    assert!(t.is_direct_chat(ALICE) && t.is_direct_chat(ALICE_UUID));
    assert!(!t.is_direct_chat(&format!("group.{GROUP}")));
    assert_eq!(t.caps().chunk_limit, 2_000);
    assert!(t.caps().pairing && t.caps().remote_control);
    assert_eq!(t.caps().style, TextStyle::Plain);

    assert_eq!(
        Value::Object(target_params("+1 555 000-2222").unwrap()),
        json!({ "recipient": [ALICE] })
    );
    assert_eq!(
        Value::Object(target_params(&format!("group.{GROUP}")).unwrap()),
        json!({ "groupId": GROUP })
    );
    assert!(target_params("group.").is_err());
    assert_eq!(parse_message_ref("+1555:1700"), Some(("+1555", 1700)));
    assert_eq!(
        parse_message_ref(&format!("{ALICE_UUID}:42")),
        Some((ALICE_UUID, 42))
    );
    assert_eq!(parse_message_ref("nope"), None);
    assert_eq!(parse_message_ref(":12"), None);
}

#[test]
fn base64_and_file_names_round_trip() {
    for input in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
        let enc = base64_encode(input);
        assert_eq!(base64_decode(&enc).as_deref(), Some(input), "{enc}");
    }
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_decode("Zm8").as_deref(), Some(&b"fo"[..]));
    assert_eq!(base64_decode("Zm9v\nYmFy").as_deref(), Some(&b"foobar"[..]));
    assert_eq!(base64_decode("-_8=").as_deref(), Some(&[0xfb, 0xff][..]));
    assert_eq!(base64_decode("Zm=9"), None);
    assert_eq!(base64_decode("Zm9v!"), None);
    let all: Vec<u8> = (0..=255).collect();
    assert_eq!(base64_decode(&base64_encode(&all)), Some(all));

    assert_eq!(sanitize_filename(Some("../../etc/passwd")), "passwd");
    assert_eq!(sanitize_filename(Some("a;b,c d.png")), "a_b_c_d.png");
    assert_eq!(sanitize_filename(Some(".hidden")), "hidden");
    assert_eq!(sanitize_filename(None), "attachment");
    assert_eq!(sanitize_mime("image/png"), "image/png");
    assert_eq!(sanitize_mime("text/plain;x=1"), "application/octet-stream");
}

#[test]
fn json_rpc_lines_are_classified() {
    assert_eq!(
        request_value(7, "send", json!({ "message": "hi" })).to_string(),
        r#"{"id":7,"jsonrpc":"2.0","method":"send","params":{"message":"hi"}}"#
    );
    assert_eq!(
        classify_line(r#"{"jsonrpc":"2.0","id":3,"result":{"timestamp":5}}"#),
        Incoming::Response {
            id: 3,
            result: Ok(json!({ "timestamp": 5 }))
        }
    );
    assert_eq!(
        classify_line(r#"{"jsonrpc":"2.0","id":"4","result":null}"#),
        Incoming::Response {
            id: 4,
            result: Ok(Value::Null)
        }
    );
    assert_eq!(
        classify_line(
            r#"{"jsonrpc":"2.0","id":5,"error":{"code":-1,"message":"bad","data":null}}"#
        ),
        Incoming::Response {
            id: 5,
            result: Err(RpcError {
                code: -1,
                message: "bad".to_owned(),
                data: None
            })
        }
    );
    assert_eq!(
        classify_line(r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{}}}"#),
        Incoming::Notification {
            method: "receive".to_owned(),
            params: json!({ "envelope": {} })
        }
    );
    assert_eq!(classify_line("INFO not json"), Incoming::Other);
    assert_eq!(classify_line(r#"{"jsonrpc":"2.0"}"#), Incoming::Other);

    // SSE payloads: bare `{envelope, account}` or a full notification.
    let bare = json!({ "envelope": { "timestamp": 1 }, "account": ME });
    assert_eq!(receive_params(bare.clone()), Some(bare.clone()));
    assert_eq!(
        receive_params(json!({ "jsonrpc": "2.0", "method": "receive", "params": bare })),
        Some(json!({ "envelope": { "timestamp": 1 }, "account": ME }))
    );
    assert_eq!(
        receive_params(json!({ "method": "other", "params": {} })),
        None
    );
    assert_eq!(receive_params(json!({ "foo": 1 })), None);
}

#[test]
fn sse_parser_handles_split_chunks_comments_and_multiline_data() {
    let mut p = SseParser::default();
    assert!(p.push(b": keep-alive\n\nevent: rec").unwrap().is_empty());
    assert!(p.push(b"eive\r\ndata: {\"a\":").unwrap().is_empty());
    let events = p.push(b"1}\r\n\r\ndata:x\ndata: y\n\n").unwrap();
    assert_eq!(
        events,
        vec![
            SseEvent {
                event: Some("receive".to_owned()),
                data: "{\"a\":1}".to_owned(),
                id: None,
            },
            SseEvent {
                event: None,
                data: "x\ny".to_owned(),
                id: None,
            }
        ]
    );
    assert!(p.push(b"\n\n").unwrap().is_empty());

    // `id:` sets the last event id, which persists until the next `id:` (SSE spec).
    let events = p
        .push(b"id: 7\nevent: receive\ndata: a\n\ndata: b\n\nid: 8\ndata: c\n\n")
        .unwrap();
    let ids: Vec<Option<&str>> = events.iter().map(|e| e.id.as_deref()).collect();
    assert_eq!(ids, vec![Some("7"), Some("7"), Some("8")]);
}

#[test]
fn rate_limits_map_to_rate_limited_with_retry_hints() {
    let by_code = rpc_error_to_channel(&RpcError {
        code: -5,
        message: "Failed to send message due to rate limiting".to_owned(),
        data: Some(json!({ "response": { "timestamp": 1, "results": [
            { "recipientAddress": { "number": ALICE }, "type": "RATE_LIMIT_FAILURE", "retryAfterSeconds": 42 }
        ] } })),
    });
    assert!(
        matches!(
            by_code,
            ChannelError::RateLimited {
                service: "Signal",
                ..
            }
        ),
        "{by_code}"
    );
    assert_eq!(by_code.retry_after(), Some(Duration::from_secs(42)));

    let by_text = rpc_error_to_channel(&RpcError {
        code: -3,
        message: "RateLimitException: Rate limit exceeded, retry after 30 seconds".to_owned(),
        data: None,
    });
    assert_eq!(by_text.retry_after(), Some(Duration::from_secs(30)));

    let by_results = rpc_error_to_channel(&RpcError {
        code: -1,
        message: "Failed to send message".to_owned(),
        data: Some(
            json!({ "response": { "results": [ { "type": "PROOF_REQUIRED_FAILURE", "token": "t", "retryAfterSeconds": "15" } ] } }),
        ),
    });
    assert_eq!(by_results.retry_after(), Some(Duration::from_secs(15)));

    let other = rpc_error_to_channel(&RpcError {
        code: -1,
        message: "Invalid group id".to_owned(),
        data: None,
    });
    assert!(
        matches!(other, ChannelError::Signal(ref m) if m == "Invalid group id (code -1)"),
        "{other}"
    );

    assert_eq!(
        send_outcome(&json!({ "timestamp": 99, "results": [ { "type": "SUCCESS" } ] })).unwrap(),
        Some(99)
    );
    assert_eq!(send_outcome(&json!({ "timestamp": 98 })).unwrap(), Some(98));
    assert_eq!(
        send_outcome(&json!({ "timestamp": 97, "results": [
            { "type": "SUCCESS" }, { "type": "UNREGISTERED_FAILURE" }
        ] }))
        .unwrap(),
        Some(97),
        "partial group delivery is a success"
    );
    let limited = send_outcome(&json!({ "timestamp": 1, "results": [
        { "type": "RATE_LIMIT_FAILURE", "retryAfterSeconds": 7 }
    ] }))
    .unwrap_err();
    assert_eq!(limited.retry_after(), Some(Duration::from_secs(7)));
    let unregistered =
        send_outcome(&json!({ "results": [ { "type": "UNREGISTERED_FAILURE" } ] })).unwrap_err();
    assert!(
        matches!(unregistered, ChannelError::Signal(ref m) if m.contains("UNREGISTERED_FAILURE"))
    );
}

#[test]
fn direct_and_group_messages_are_parsed_with_refs() {
    let msg = parse_receive(&dm(ALICE, 1_700_000_000_001, "hello bot"), &ctx()).unwrap();
    assert_eq!(msg.chat, ALICE);
    assert_eq!(msg.sender.as_deref(), Some(ALICE));
    assert_eq!(msg.sender_name.as_deref(), Some("Alice"));
    assert!(msg.is_dm && !msg.untrusted);
    assert_eq!(msg.text, "hello bot");
    assert_eq!(
        msg.message_ref.as_deref(),
        Some("+15550002222:1700000000001")
    );
    assert_eq!(msg.reply_to_ref, None);

    let mut quoted = group_msg(BOB, GROUP, 5, "allow");
    quoted["envelope"]["dataMessage"]["quote"] = json!({
        "id": 1_700_000_000_500_i64, "author": ME, "authorNumber": ME,
        "authorUuid": "f00", "text": "Permission needed"
    });
    let msg = parse_receive(&quoted, &ctx()).unwrap();
    assert_eq!(msg.chat, format!("group.{GROUP}"));
    assert!(!msg.is_dm);
    assert_eq!(msg.sender.as_deref(), Some(BOB));
    // Quoting the bridge's own prompt yields the same ref `send` returned for it.
    assert_eq!(
        msg.reply_to_ref.as_deref(),
        Some("+15550001111:1700000000500")
    );

    // UUID-only senders (number hidden) are identified by their ACI.
    let mut hidden = dm(ALICE, 9, "hi");
    hidden["envelope"]["source"] = json!(ALICE_UUID);
    hidden["envelope"]["sourceNumber"] = Value::Null;
    let msg = parse_receive(&hidden, &ctx()).unwrap();
    assert_eq!(msg.chat, ALICE_UUID);
    assert_eq!(
        msg.message_ref.as_deref(),
        Some(&*format!("{ALICE_UUID}:9"))
    );

    // A UUID named in the allowlist wins over the number.
    let uuid_ctx = ParseCtx {
        account: ME.to_owned(),
        uuid_chats: [ALICE_UUID.to_owned()].into_iter().collect(),
        number_ids: [ALICE.to_owned()].into_iter().collect(),
    };
    let msg = parse_receive(&dm(ALICE, 10, "hi"), &uuid_ctx).unwrap();
    assert_eq!(msg.chat, ALICE_UUID);
    assert_eq!(msg.sender.as_deref(), Some(ALICE_UUID));

    // Anyone not allowlisted by number is identified by their account (ACI): a pairing
    // request pins the ACI, and the number only shows as the display name.
    let aci_ctx = ParseCtx {
        account: ME.to_owned(),
        ..ParseCtx::default()
    };
    let mut nameless = dm(ALICE, 11, "hi");
    nameless["envelope"]["sourceName"] = Value::Null;
    let msg = parse_receive(&nameless, &aci_ctx).unwrap();
    assert_eq!(msg.chat, ALICE_UUID);
    assert_eq!(msg.sender.as_deref(), Some(ALICE_UUID));
    assert_eq!(msg.sender_name.as_deref(), Some(ALICE));
    // The same number on a new account (reassigned number) is a different sender.
    let mut recycled = dm(ALICE, 12, "hi");
    recycled["envelope"]["sourceUuid"] = json!("0b9e1c55-7d43-4c1e-9a52-3f1d2e8c4b77");
    let msg = parse_receive(&recycled, &aci_ctx).unwrap();
    assert_eq!(msg.chat, "0b9e1c55-7d43-4c1e-9a52-3f1d2e8c4b77");
}

#[test]
fn mentions_are_rewritten_and_own_mentions_removed() {
    let mut m = group_msg(ALICE, GROUP, 3, "");
    m["envelope"]["dataMessage"]["message"] = json!("\u{FFFC} ask \u{FFFC} about 😀 \u{FFFC}");
    m["envelope"]["dataMessage"]["mentions"] = json!([
        { "name": ME, "number": ME, "uuid": "u-me", "start": 0, "length": 1 },
        { "name": "Bob", "number": BOB, "uuid": "u-bob", "start": 6, "length": 1 },
        // After an emoji (2 UTF-16 units).
        { "name": "", "number": null, "uuid": "u-carol", "start": 17, "length": 1 }
    ]);
    let msg = parse_receive(&m, &ctx()).unwrap();
    assert_eq!(msg.text, " ask @Bob about 😀 @u-carol");
    // Mentioning the bridge's account addresses it (mention gating); others do not.
    assert!(msg.addressed);
    m["envelope"]["dataMessage"]["mentions"] =
        json!([{ "name": "Bob", "number": BOB, "uuid": "u-bob", "start": 6, "length": 1 }]);
    assert!(!parse_receive(&m, &ctx()).unwrap().addressed);
    // So does quoting one of its messages.
    m["envelope"]["dataMessage"]["quote"] = json!({ "id": 99, "authorNumber": ME });
    assert!(parse_receive(&m, &ctx()).unwrap().addressed);
}

#[test]
fn attachments_become_media_with_fetch_references() {
    let m = envelope(
        ALICE,
        4,
        json!({
            "timestamp": 4, "message": null,
            "attachments": [
                { "contentType": "audio/aac", "filename": null, "id": "voice1.aac", "size": 9, "voiceNote": true },
                { "contentType": "image/jpeg", "filename": "cat.jpg", "id": "img1", "size": 100 },
                { "contentType": "application/pdf", "filename": "doc.pdf", "id": "doc1" },
                { "contentType": "image/png", "filename": "no-id.png" }
            ]
        }),
    );
    let msg = parse_receive(&m, &ctx()).unwrap();
    assert_eq!(msg.text, "");
    assert_eq!(msg.media.len(), 3);
    assert_eq!(msg.media[0].kind, MediaKind::Audio);
    assert_eq!(msg.media[0].filename.as_deref(), Some("voice-voice1.aac"));
    assert_eq!(msg.media[0].size, Some(9));
    assert_eq!(
        serde_json::from_str::<Value>(&msg.media[0].source).unwrap(),
        json!({ "id": "voice1.aac", "recipient": ALICE })
    );
    assert_eq!(msg.media[1].kind, MediaKind::Image);
    assert_eq!(msg.media[1].mime_type.as_deref(), Some("image/jpeg"));
    assert_eq!(msg.media[2].kind, MediaKind::File);

    let g = envelope(
        BOB,
        5,
        json!({
            "message": "see file", "groupInfo": { "groupId": GROUP, "type": "DELIVER" },
            "attachments": [ { "contentType": "text/plain", "id": "t1", "size": 3 } ]
        }),
    );
    let msg = parse_receive(&g, &ctx()).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&msg.media[0].source).unwrap(),
        json!({ "id": "t1", "groupId": GROUP })
    );
    assert_eq!(msg.message_ref.as_deref(), Some("+15550003333:5"));
}

#[test]
fn non_messages_and_own_messages_are_ignored() {
    let c = ctx();
    let base = |extra: Value| {
        let mut env = json!({ "source": ALICE, "sourceNumber": ALICE, "timestamp": 1 });
        if let (Some(obj), Some(more)) = (env.as_object_mut(), extra.as_object()) {
            for (k, v) in more {
                obj.insert(k.clone(), v.clone());
            }
        }
        json!({ "account": ME, "envelope": env })
    };
    for (what, params) in [
        (
            "sync",
            base(json!({ "syncMessage": { "sentMessage": { "message": "x" } } })),
        ),
        (
            "receipt",
            base(json!({ "receiptMessage": { "isDelivery": true } })),
        ),
        (
            "typing",
            base(json!({ "typingMessage": { "action": "STARTED" } })),
        ),
        (
            "reaction",
            base(json!({ "dataMessage": { "message": null, "reaction": { "emoji": "👍" } } })),
        ),
        (
            "empty",
            base(json!({ "dataMessage": { "message": "   " } })),
        ),
        (
            "group update",
            base(
                json!({ "dataMessage": { "message": "x", "groupInfo": { "groupId": GROUP, "type": "UPDATE" } } }),
            ),
        ),
        ("own", dm(ME, 1, "echo")),
        (
            "no sender",
            json!({ "envelope": { "dataMessage": { "message": "x" } } }),
        ),
        (
            "other account",
            json!({ "account": BOB, "envelope": { "sourceNumber": ALICE, "dataMessage": { "message": "x" } } }),
        ),
    ] {
        assert!(
            parse_receive(&params, &c).is_none(),
            "{what} must be ignored"
        );
    }
}

#[test]
fn cli_resolution_and_stderr_hints() {
    let dir = TempDir::new().unwrap();
    let err = resolve_cli(None, Some(dir.path().as_os_str())).unwrap_err();
    assert!(
        matches!(err, ChannelError::Config(ref m) if m.contains("not found on PATH")),
        "{err}"
    );
    assert!(matches!(
        resolve_cli(Some("/nonexistent/signal-cli"), None),
        Err(ChannelError::Config(_))
    ));
    #[cfg(unix)]
    {
        let script = write_script(dir.path(), "signal-cli", "#!/bin/sh\nexit 0\n");
        assert_eq!(
            resolve_cli(None, Some(dir.path().as_os_str())).unwrap(),
            script
        );
        assert_eq!(
            resolve_cli(Some(script.to_str().unwrap()), None).unwrap(),
            script
        );
        let plain = dir.path().join("not-exec");
        std::fs::write(&plain, "x").unwrap();
        assert!(resolve_cli(Some(plain.to_str().unwrap()), None).is_err());
    }
    assert!(fatal_stderr_hint("User +15550001111 is not registered.", ME).is_some());
    assert!(fatal_stderr_hint("WARN  Failed to refresh pre keys", ME).is_none());
}

// ============================================================================
// stdio session over an in-process duplex stream
// ============================================================================

#[tokio::test]
async fn stdio_session_matches_responses_and_forwards_notifications() {
    let (rpc, mut out_rx) = StdioRpc::new(Duration::from_secs(5));
    rpc.up.store(true, Ordering::SeqCst);
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client_r, client_w) = tokio::io::split(client);
    let (server_r, mut server_w) = tokio::io::split(server);
    let (inbound_tx, mut inbound_rx) = mpsc::unbounded_channel();
    let session_rpc = Arc::clone(&rpc);
    let session = tokio::spawn(async move {
        run_session(client_r, client_w, &mut out_rx, &session_rpc, &inbound_tx).await
    });

    let server_task = tokio::spawn(async move {
        let mut lines = BufReader::new(server_r).lines();
        // Two requests; answer them out of order with a notification in between.
        let first: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let second: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let mut out = String::new();
        out.push_str(&format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "id": second["id"], "error": { "code": -1, "message": "nope" } })
        ));
        out.push_str("not json at all\n\n");
        out.push_str(&format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "method": "receive", "params": dm(ALICE, 1, "hi") })
        ));
        out.push_str(&format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "id": first["id"], "result": { "timestamp": 77 } })
        ));
        server_w.write_all(out.as_bytes()).await.unwrap();
        (first, second, server_w)
    });

    let first_call = {
        let rpc = Arc::clone(&rpc);
        tokio::spawn(async move { rpc.call_raw("send", json!({ "message": "one" })).await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    let b = rpc.call_raw("sendTyping", json!({})).await;
    let a = first_call.await.unwrap();
    assert_eq!(a.unwrap(), Ok(json!({ "timestamp": 77 })));
    assert_eq!(b.unwrap().unwrap_err().message, "nope");
    let (first, second, server_w) = server_task.await.unwrap();
    assert_eq!(first["method"], "send");
    assert_eq!(first["params"]["message"], "one");
    assert_eq!(second["method"], "sendTyping");
    let note = tokio::time::timeout(WAIT, inbound_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(note["envelope"]["dataMessage"]["message"], "hi");

    // A call that is never answered fails once the process output closes.
    let pending = {
        let rpc = Arc::clone(&rpc);
        tokio::spawn(async move { rpc.call_raw("version", json!({})).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(server_w);
    let end = tokio::time::timeout(WAIT, session).await.unwrap().unwrap();
    assert_eq!(end, SessionEnd::Eof);
    rpc.up.store(false, Ordering::SeqCst);
    rpc.fail_all();
    let err = tokio::time::timeout(WAIT, pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("exited before answering"), "{err}");
    let down = rpc.call_raw("version", json!({})).await.unwrap_err();
    assert!(down.to_string().contains("not running"), "{down}");
}

// ============================================================================
// Fake `signal-cli` (POSIX sh) for stdio mode
// ============================================================================

#[cfg(unix)]
fn write_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, body).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    path
}

/// A fake `signal-cli jsonRpc`: logs argv and requests to `<state>/`, answers `version`,
/// `send` and everything else, emits `<state>/inbound` lines as notifications and kills
/// itself when `<state>/crash` appears.
#[cfg(unix)]
fn fake_cli(bin: &std::path::Path, state: &std::path::Path) -> PathBuf {
    let state = state.display();
    let body = format!(
        r#"#!/bin/sh
S="{state}"
echo "$*" >> "$S/starts"
echo "INFO  Fake signal-cli started" >&2
main=$$
(
  while :; do
    kill -0 "$main" 2>/dev/null || exit 0
    if [ -f "$S/inbound" ]; then
      mv "$S/inbound" "$S/inbound.sending" && cat "$S/inbound.sending" && rm -f "$S/inbound.sending"
    fi
    if [ -f "$S/crash" ]; then
      rm -f "$S/crash"
      kill "$main"
      exit 0
    fi
    sleep 0.05
  done
) &
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$S/requests"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"version"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"version":"0.13.99"}}}}\n' "$id" ;;
    *'"method":"send"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"timestamp":1700000000999,"results":[{{"type":"SUCCESS"}}]}}}}\n' "$id" ;;
    *) printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id" ;;
  esac
done
kill $! 2>/dev/null
"#
    );
    write_script(bin, "signal-cli", &body)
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
    config: SignalConfig,
    path_env: Option<OsString>,
) -> Running {
    start_bridge_with(daemon, tmp, config, path_env, fast_timing())
}

fn start_bridge_with(
    daemon: &FakeDaemon,
    tmp: &TempDir,
    config: SignalConfig,
    path_env: Option<OsString>,
    timing: Timing,
) -> Running {
    let options = BridgeOptions {
        ws_url: daemon.url.clone(),
        data_dir: tmp.path().to_path_buf(),
        routes: Vec::new(),
        collect_debounce_ms: 0,
        voice: crate::chat_core::testkit::test_voice(path_env.as_deref()),
    };
    let (tx, rx) = watch::channel(false);
    let task = tokio::spawn(run_with(options, config, rx, path_env, timing));
    Running {
        task,
        _shutdown: tx,
    }
}

async fn expect_status(daemon: &mut FakeDaemon, state: ChannelState, detail_part: &str) {
    let what = format!("{state:?} status containing {detail_part:?}");
    daemon
        .expect(&what, |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.state == state
                    && report.detail.as_deref().unwrap_or("").contains(detail_part))
        })
        .await;
}

async fn wait_until(what: &str, cond: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !cond() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn read_lines(path: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
fn push_inbound(state: &std::path::Path, params: &Value) {
    let line = json!({ "jsonrpc": "2.0", "method": "receive", "params": params });
    let tmp = state.join("inbound.tmp");
    std::fs::write(&tmp, format!("{line}\n")).unwrap();
    std::fs::rename(&tmp, state.join("inbound")).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_bridge_round_trip_and_restart() {
    let (mut daemon, _bot, main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let bin = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    fake_cli(bin.path(), state.path());
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(None),
        Some(bin.path().as_os_str().to_owned()),
    );

    daemon
        .expect("connected status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.state == ChannelState::Connected
                    && report.account.as_deref() == Some(ME))
        })
        .await;
    assert_eq!(
        read_lines(&state.path().join("starts")),
        vec![format!("-a {ME} -o json jsonRpc")]
    );

    push_inbound(
        state.path(),
        &dm(ALICE, 1_700_000_000_001, "hello over stdio"),
    );
    let (session, text, untrusted) = daemon.expect_send_message().await;
    assert_eq!(
        (session, text.as_str(), untrusted),
        (main.id, "hello over stdio", false)
    );
    daemon.push(ServerFrame::Event {
        event: assistant_text(main.id, 1, "Reply from the bot"),
    });
    let requests = state.path().join("requests");
    wait_until("send request", || {
        read_lines(&requests)
            .iter()
            .any(|l| l.contains(r#""method":"send""#))
    })
    .await;
    let send: Value = read_lines(&requests)
        .iter()
        .find(|l| l.contains(r#""method":"send""#))
        .map(|l| serde_json::from_str(l).unwrap())
        .unwrap();
    assert_eq!(send["params"]["recipient"], json!([ALICE]));
    assert_eq!(send["params"]["message"], "Reply from the bot");
    assert!(
        send["params"].get("account").is_none(),
        "stdio mode is single-account"
    );
    assert!(
        read_lines(&requests)
            .iter()
            .any(|l| l.contains(r#""method":"sendTyping""#))
    );

    // The process dies: Degraded, restart with backoff, Connected again.
    std::fs::write(state.path().join("crash"), "").unwrap();
    expect_status(&mut daemon, ChannelState::Degraded, "signal-cli exited").await;
    expect_status(&mut daemon, ChannelState::Connected, "").await;
    assert_eq!(read_lines(&state.path().join("starts")).len(), 2);
    push_inbound(state.path(), &dm(ALICE, 1_700_000_000_002, "after restart"));
    let (_, text, _) = daemon.expect_send_message().await;
    assert_eq!(text, "after restart");
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_unregistered_account_is_fatal() {
    let (daemon, _, _) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let bin = TempDir::new().unwrap();
    let cli = write_script(
        bin.path(),
        "my-signal-cli",
        "#!/bin/sh\necho \"User $2 is not registered.\" >&2\nexit 1\n",
    );
    let mut cfg = config(None);
    cfg.cli_path = Some(cli.to_string_lossy().into_owned());
    let mut running = start_bridge(&daemon, &tmp, cfg, None);
    let result = tokio::time::timeout(WAIT, &mut running.task)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(result, Err(ChannelError::Config(ref m)) if m.contains("not registered") && m.contains(ME)),
        "{result:?}"
    );
}

#[tokio::test]
async fn missing_signal_cli_fails_cleanly() {
    let (mut daemon, _, _) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let empty = TempDir::new().unwrap();
    let timing = fast_timing();
    let mut running = start_bridge_with(
        &daemon,
        &tmp,
        config(None),
        Some(empty.path().as_os_str().to_owned()),
        timing,
    );
    // The Failed status reaches the daemon before the bridge stops.
    expect_status(&mut daemon, ChannelState::Failed, "not found on PATH").await;
    let result = tokio::time::timeout(WAIT, &mut running.task)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(result, Err(ChannelError::Config(ref m)) if m.contains("signal-cli")),
        "{result:?}"
    );

    let mut bad = config(Some("ftp://example.org"));
    bad.allowed_chat_ids.clear();
    let mut running = start_bridge(&daemon, &tmp, bad, None);
    let result = tokio::time::timeout(WAIT, &mut running.task).await.unwrap();
    assert!(matches!(result, Ok(Err(ChannelError::Config(_)))));
    let mut empty_account = config(None);
    empty_account.account = "  ".to_owned();
    let mut running = start_bridge(&daemon, &tmp, empty_account, None);
    let result = tokio::time::timeout(WAIT, &mut running.task).await.unwrap();
    assert!(matches!(result, Ok(Err(ChannelError::Config(_)))));
}

// ============================================================================
// Mock `signal-cli daemon --http`
// ============================================================================

#[derive(Debug, Default)]
struct Mock {
    calls: Vec<Value>,
    send_errors: VecDeque<Value>,
    attachments: HashMap<String, Vec<u8>>,
    accounts: Vec<String>,
    sse_clients: usize,
    sse_queries: Vec<HashMap<String, String>>,
    /// The event stream refuses accounts missing from `accounts` (400).
    reject_unknown_accounts: bool,
    /// `Last-Event-ID` header of each event stream request.
    sse_last_ids: Vec<Option<String>>,
    /// Every pushed event with its id (signal-cli keeps the last 1000 for resuming clients).
    sse_buffer: Vec<(u64, String)>,
    sent: usize,
}

type Shared = Arc<Mutex<Mock>>;

#[derive(Clone)]
struct MockState {
    mock: Shared,
    events: broadcast::Sender<(u64, String)>,
}

fn mock(state: &Shared) -> std::sync::MutexGuard<'_, Mock> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn rpc_handler(State(st): State<MockState>, axum::Json(req): axum::Json<Value>) -> Response {
    let id = req["id"].clone();
    let params = req["params"].clone();
    let mut m = mock(&st.mock);
    m.calls.push(req.clone());
    let ok = |result: Value| axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    let fail = |error: Value| axum::Json(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
    match req["method"].as_str().unwrap_or_default() {
        "version" => ok(json!({ "version": "0.13.99" })).into_response(),
        "listAccounts" => ok(Value::Array(
            m.accounts.iter().map(|a| json!({ "number": a })).collect(),
        ))
        .into_response(),
        "send" => {
            if let Some(err) = m.send_errors.pop_front() {
                return fail(err).into_response();
            }
            m.sent += 1;
            ok(json!({
                "timestamp": 1_700_000_100_000_i64 + m.sent as i64,
                "results": [ { "recipientAddress": { "number": params["recipient"][0] }, "type": "SUCCESS" } ]
            }))
            .into_response()
        }
        "sendTyping" => ok(json!({})).into_response(),
        "getAttachment" => match params["id"].as_str().and_then(|id| m.attachments.get(id)) {
            Some(bytes) => ok(json!({ "data": base64_encode(bytes) })).into_response(),
            None => fail(json!({ "code": -1, "message": "Attachment not found" })).into_response(),
        },
        _ => fail(json!({ "code": -32601, "message": "Method not implemented" })).into_response(),
    }
}

async fn events_handler(
    State(st): State<MockState>,
    Query(query): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    // Like signal-cli in multi-account mode: an unknown account's stream is a 400.
    {
        let m = mock(&st.mock);
        if m.reject_unknown_accounts
            && !query
                .get("account")
                .is_some_and(|a| m.accounts.iter().any(|x| x == a))
        {
            return axum::http::StatusCode::BAD_REQUEST.into_response();
        }
    }
    let rx = st.events.subscribe();
    let last_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    // Like signal-cli: a known `Last-Event-ID` first replays the buffered events after it.
    let replay: VecDeque<(u64, String)> = {
        let mut m = mock(&st.mock);
        m.sse_clients += 1;
        m.sse_queries.push(query);
        m.sse_last_ids.push(last_id.clone());
        match last_id.and_then(|id| id.parse::<u64>().ok()) {
            Some(after) => m
                .sse_buffer
                .iter()
                .filter(|(seq, _)| *seq > after)
                .cloned()
                .collect(),
            None => VecDeque::new(),
        }
    };
    let event = |seq: u64, data: String| {
        Ok::<_, Infallible>(
            Event::default()
                .id(seq.to_string())
                .event("receive")
                .data(data),
        )
    };
    let stream =
        futures_util::stream::unfold((replay, rx), move |(mut replay, mut rx)| async move {
            if let Some((seq, data)) = replay.pop_front() {
                return Some((event(seq, data), (replay, rx)));
            }
            loop {
                match rx.recv().await {
                    Ok((_, data)) if data == "__close__" => return None,
                    Ok((seq, data)) => return Some((event(seq, data), (replay, rx))),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        });
    Sse::new(stream).into_response()
}

struct MockDaemon {
    url: String,
    state: MockState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockDaemon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockDaemon {
    async fn start() -> Self {
        let (events, _) = broadcast::channel(64);
        let state = MockState {
            mock: Arc::new(Mutex::new(Mock {
                accounts: vec![ME.to_owned()],
                ..Mock::default()
            })),
            events,
        };
        let app = Router::new()
            .route("/api/v1/rpc", post(rpc_handler))
            .route("/api/v1/events", get(events_handler))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}/"),
            state,
            task,
        }
    }

    fn m(&self) -> std::sync::MutexGuard<'_, Mock> {
        mock(&self.state.mock)
    }

    async fn wait_sse(&self, n: usize) {
        wait_until("event stream client", || self.m().sse_clients >= n).await;
        // The subscription is taken before the counter rises; give the response a moment.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    fn push(&self, params: &Value) {
        let data = params.to_string();
        let seq = {
            let mut m = self.m();
            let seq = m.sse_buffer.len() as u64 + 1;
            m.sse_buffer.push((seq, data.clone()));
            seq
        };
        let _ = self.state.events.send((seq, data));
    }

    fn calls(&self, method: &str) -> Vec<Value> {
        self.m()
            .calls
            .iter()
            .filter(|c| c["method"] == method)
            .map(|c| c["params"].clone())
            .collect()
    }

    async fn wait_call(&self, method: &str, cond: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if let Some(p) = self.calls(method).into_iter().find(|p| cond(p)) {
                return p;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {method}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn http_transport(url: &str) -> SignalTransport {
    let endpoints = HttpEndpoints::new(url, ME).unwrap();
    SignalTransport {
        rpc: Rpc::Http(HttpRpc::new(endpoints.rpc, Duration::from_secs(5)).unwrap()),
        account: ME.to_owned(),
        outbound_dir: PathBuf::from("/nonexistent"),
    }
}

#[tokio::test]
async fn http_transport_sends_quotes_files_and_maps_errors() {
    let daemon = MockDaemon::start().await;
    let t = http_transport(&daemon.url);

    let id = t
        .send(OutboundMessage {
            chat: ALICE.to_owned(),
            text: "hi".to_owned(),
            reply_to: Some(format!("{ALICE}:1700000000001")),
            title: None,
            kind: chat_core::MessageKind::Reply,
        })
        .await
        .unwrap();
    assert_eq!(id.as_deref(), Some("+15550001111:1700000100001"));
    let p = &daemon.calls("send")[0];
    assert_eq!(
        *p,
        json!({
            "account": ME, "recipient": [ALICE], "message": "hi",
            "quoteTimestamp": 1_700_000_000_001_i64, "quoteAuthor": ALICE
        })
    );

    t.send_file(
        format!("group.{GROUP}"),
        None,
        OutboundFile {
            filename: "re port.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            bytes: b"foobar".to_vec(),
            caption: Some("the report".to_owned()),
        },
    )
    .await
    .unwrap();
    let p = &daemon.calls("send")[1];
    assert_eq!(p["groupId"], GROUP);
    assert_eq!(p["message"], "the report");
    assert_eq!(
        p["attachments"],
        json!(["data:text/plain;filename=re_port.txt;base64,Zm9vYmFy"])
    );

    t.typing(ALICE.to_owned()).await;
    assert_eq!(
        daemon.calls("sendTyping")[0],
        json!({ "account": ME, "recipient": [ALICE] })
    );

    daemon.m().send_errors.push_back(json!({
        "code": -5, "message": "Failed to send message due to rate limiting",
        "data": { "response": { "timestamp": 1, "results": [ { "type": "RATE_LIMIT_FAILURE", "retryAfterSeconds": 12 } ] } }
    }));
    daemon
        .m()
        .send_errors
        .push_back(json!({ "code": -1, "message": "Invalid recipient" }));
    let msg = OutboundMessage {
        chat: ALICE.to_owned(),
        text: "again".to_owned(),
        reply_to: None,
        title: None,
        kind: chat_core::MessageKind::Reply,
    };
    let err = t.send(msg.clone()).await.unwrap_err();
    assert!(matches!(err, ChannelError::RateLimited { .. }), "{err}");
    assert_eq!(err.retry_after(), Some(Duration::from_secs(12)));
    let err = t.send(msg).await.unwrap_err();
    assert!(matches!(err, ChannelError::Signal(ref m) if m.contains("Invalid recipient")));

    // Attachments are fetched with getAttachment and written below dest_dir.
    let tmp = TempDir::new().unwrap();
    daemon
        .m()
        .attachments
        .insert("img1".to_owned(), vec![9; 300]);
    let media = InboundMedia {
        kind: MediaKind::Image,
        source: json!({ "id": "img1", "recipient": ALICE }).to_string(),
        filename: Some("../cat.jpg".to_owned()),
        mime_type: Some("image/jpeg".to_owned()),
        size: Some(300),
    };
    let (path, size) = t
        .download(media.clone(), tmp.path().to_path_buf())
        .await
        .unwrap();
    assert_eq!(size, 300);
    assert!(path.starts_with(tmp.path()) && path.ends_with("cat.jpg"));
    assert_eq!(std::fs::read(&path).unwrap(), vec![9; 300]);
    assert_eq!(
        daemon.calls("getAttachment")[0],
        json!({ "account": ME, "id": "img1", "recipient": ALICE })
    );
    let missing = InboundMedia {
        source: json!({ "id": "gone", "groupId": GROUP }).to_string(),
        ..media
    };
    assert!(t.download(missing, tmp.path().to_path_buf()).await.is_err());
}

#[tokio::test]
async fn stdio_send_file_uses_a_temporary_path() {
    let tmp = TempDir::new().unwrap();
    let (rpc, mut out_rx) = StdioRpc::new(Duration::from_secs(5));
    rpc.up.store(true, Ordering::SeqCst);
    let t = Arc::new(SignalTransport {
        rpc: Rpc::Stdio(Arc::clone(&rpc)),
        account: ME.to_owned(),
        outbound_dir: tmp.path().join("signal-outbound"),
    });
    let sender = {
        let t = Arc::clone(&t);
        tokio::spawn(async move {
            t.send_file(
                ALICE.to_owned(),
                None,
                OutboundFile {
                    filename: "chart.png".to_owned(),
                    mime_type: "image/png".to_owned(),
                    bytes: vec![1, 2, 3],
                    caption: None,
                },
            )
            .await
        })
    };
    let line = tokio::time::timeout(WAIT, out_rx.recv())
        .await
        .unwrap()
        .unwrap();
    let req: Value = serde_json::from_str(&line).unwrap();
    let path = PathBuf::from(req["params"]["attachments"][0].as_str().unwrap());
    assert!(path.starts_with(tmp.path().join("signal-outbound")));
    assert!(path.ends_with("chart.png"));
    assert_eq!(std::fs::read(&path).unwrap(), vec![1, 2, 3]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    rpc.resolve(
        req["id"].as_u64().unwrap(),
        Ok(json!({ "timestamp": 5, "results": [ { "type": "SUCCESS" } ] })),
    );
    let id = sender.await.unwrap().unwrap();
    assert_eq!(id.as_deref(), Some("+15550001111:5"));
    assert!(!path.exists(), "temporary attachment removed after sending");
}

// ============================================================================
// End to end: mock HTTP daemon + fake Hespa daemon
// ============================================================================

#[tokio::test]
async fn http_dm_reaches_the_daemon_and_the_reply_reaches_the_sender() {
    let signal = MockDaemon::start().await;
    let (mut daemon, _bot, main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let _bridge = start_bridge(&daemon, &tmp, config(Some(&signal.url)), None);
    daemon
        .expect("connected status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.state == ChannelState::Connected
                    && report.channel == ChannelKind::Signal
                    && report.account.as_deref() == Some(ME))
        })
        .await;
    signal.wait_sse(1).await;
    assert_eq!(
        signal.m().sse_queries[0].get("account").map(String::as_str),
        Some(ME)
    );

    // Events for other accounts of a multi-account daemon are ignored.
    let mut foreign = dm(ALICE, 1, "not for us");
    foreign["account"] = json!(BOB);
    signal.push(&foreign);
    signal.push(&dm(ALICE, 1_700_000_000_001, "hello bot"));
    let (session, text, untrusted) = daemon.expect_send_message().await;
    assert_eq!(
        (session, text.as_str(), untrusted),
        (main.id, "hello bot", false)
    );

    daemon.push(ServerFrame::Event {
        event: assistant_text(main.id, 1, "Hello **Alice**"),
    });
    let reply = signal
        .wait_call("send", |p| p["message"] == "Hello **Alice**")
        .await;
    assert_eq!(reply["recipient"], json!([ALICE]));
    assert_eq!(reply["account"], ME);
    assert!(reply.get("quoteTimestamp").is_none());
    signal
        .wait_call("sendTyping", |p| p["recipient"] == json!([ALICE]))
        .await;
    let frames = daemon.drain();
    assert_eq!(
        frames
            .iter()
            .filter(|f| matches!(f, ClientFrame::SendMessage { .. }))
            .count(),
        0,
        "the foreign event produced no message: {frames:?}"
    );
}

#[tokio::test]
async fn http_groups_follow_the_allowlist_and_allowed_user_ids() {
    let signal = MockDaemon::start().await;
    let (mut daemon, _bot, main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let mut cfg = config(Some(&signal.url));
    cfg.allowed_chat_ids = vec![format!("group.{GROUP}")];
    cfg.allowed_user_ids = vec!["+1 555 000 2222".to_owned()];
    let _bridge = start_bridge(&daemon, &tmp, cfg, None);
    expect_status(&mut daemon, ChannelState::Connected, "").await;
    signal.wait_sse(1).await;

    signal.push(&group_msg(BOB, GROUP, 1, "from bob"));
    signal.push(&group_msg(ALICE, OTHER_GROUP, 2, "wrong group"));
    signal.push(&group_msg(ALICE, GROUP, 3, "from alice"));
    let (session, text, _) = daemon.expect_send_message().await;
    assert_eq!((session, text.as_str()), (main.id, "from alice"));

    daemon.push(ServerFrame::Event {
        event: assistant_text(main.id, 1, "group reply"),
    });
    let reply = signal
        .wait_call("send", |p| p["message"] == "group reply")
        .await;
    assert_eq!(reply["groupId"], GROUP);
    assert!(reply.get("recipient").is_none());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let frames = daemon.drain();
    assert!(
        !frames.iter().any(|f| matches!(
            f,
            ClientFrame::SendMessage { .. } | ClientFrame::CreatePairingCode { .. }
        )),
        "{frames:?}"
    );
    assert_eq!(signal.calls("send").len(), 1);
}

#[tokio::test]
async fn http_unknown_dm_gets_a_pairing_code() {
    let signal = MockDaemon::start().await;
    let (mut daemon, _bot, _main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let _bridge = start_bridge(&daemon, &tmp, config(Some(&signal.url)), None);
    expect_status(&mut daemon, ChannelState::Connected, "").await;
    signal.wait_sse(1).await;

    signal.push(&dm(STRANGER, 1, "let me in"));
    let pairing = daemon
        .expect("pairing request", |f| {
            matches!(f, ClientFrame::CreatePairingCode { .. })
        })
        .await;
    assert!(matches!(
        pairing,
        ClientFrame::CreatePairingCode { channel: ChannelKind::Signal, ref external_id, ref display_name }
            if external_id == STRANGER_UUID && display_name == "signal:Alice"
    ));
    let code: hespa_proto::ChannelPairingCode = serde_json::from_value(json!({
        "code": "PAIR42", "channel": "signal", "external_id": STRANGER_UUID, "display_name": "x",
        "created_at": "2026-12-10T00:00:00Z", "expires_at": "2026-12-10T01:00:00Z"
    }))
    .unwrap();
    daemon.push(ServerFrame::PairingCodes { codes: vec![code] });
    let reply = signal
        .wait_call("send", |p| {
            p["message"].as_str().is_some_and(|m| m.contains("PAIR42"))
        })
        .await;
    assert_eq!(reply["recipient"], json!([STRANGER_UUID]));
    let frames = daemon.drain();
    assert!(
        !frames
            .iter()
            .any(|f| matches!(f, ClientFrame::SendMessage { .. })),
        "{frames:?}"
    );
}

#[tokio::test]
async fn http_voice_notes_are_transcribed_and_failed_downloads_keep_the_text() {
    let signal = MockDaemon::start().await;
    let (mut daemon, _bot, main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let bin = TempDir::new().unwrap();
    #[cfg(unix)]
    write_script(
        bin.path(),
        "whisper",
        "#!/bin/sh\necho \"please run the tests\"\n",
    );
    signal
        .m()
        .attachments
        .insert("voice1".to_owned(), b"fake aac".to_vec());
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(Some(&signal.url)),
        Some(bin.path().as_os_str().to_owned()),
    );
    expect_status(&mut daemon, ChannelState::Connected, "").await;
    signal.wait_sse(1).await;

    signal.push(&envelope(
        ALICE,
        1,
        json!({
            "timestamp": 1, "message": null,
            "attachments": [ { "contentType": "audio/aac", "id": "voice1", "size": 8, "voiceNote": true } ]
        }),
    ));
    #[cfg(unix)]
    {
        let (session, text, _) = daemon.expect_send_message().await;
        assert_eq!((session, text.as_str()), (main.id, "please run the tests"));
        assert_eq!(
            signal.calls("getAttachment")[0],
            json!({ "account": ME, "id": "voice1", "recipient": ALICE })
        );
    }

    signal.push(&envelope(
        ALICE,
        2,
        json!({
            "timestamp": 2, "message": "look at this",
            "attachments": [ { "contentType": "image/png", "filename": "shot.png", "id": "missing", "size": 10 } ]
        }),
    ));
    let (_, text, _) = daemon.expect_send_message().await;
    assert_eq!(text, "look at this");
    let note = signal
        .wait_call("send", |p| {
            p["message"]
                .as_str()
                .is_some_and(|m| m.contains("Failed to download shot.png"))
        })
        .await;
    assert_eq!(note["recipient"], json!([ALICE]));
    let _ = main;
}

#[tokio::test]
async fn http_event_stream_reconnects_and_unknown_accounts_are_fatal() {
    let signal = MockDaemon::start().await;
    let (mut daemon, _bot, main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let _bridge = start_bridge(&daemon, &tmp, config(Some(&signal.url)), None);
    expect_status(&mut daemon, ChannelState::Connected, "").await;
    signal.wait_sse(1).await;
    signal.push(&dm(ALICE, 4, "before the drop"));
    let (_, text, _) = daemon.expect_send_message().await;
    assert_eq!(text, "before the drop");
    let _ = signal.state.events.send((0, "__close__".to_owned()));
    expect_status(&mut daemon, ChannelState::Degraded, "event stream ended").await;
    // Arrives while the bridge is reconnecting: replayed via `Last-Event-ID`, not lost.
    signal.push(&dm(ALICE, 5, "while reconnecting"));
    expect_status(&mut daemon, ChannelState::Connected, "").await;
    signal.wait_sse(2).await;
    assert_eq!(
        signal.m().sse_last_ids,
        vec![None, Some("1".to_owned())],
        "the reconnect resumes after the last event"
    );
    let (session, text, _) = daemon.expect_send_message().await;
    assert_eq!((session, text.as_str()), (main.id, "while reconnecting"));
    signal.push(&dm(ALICE, 6, "still here"));
    let (session, text, _) = daemon.expect_send_message().await;
    assert_eq!((session, text.as_str()), (main.id, "still here"));

    let other = MockDaemon::start().await;
    other.m().accounts = vec![BOB.to_owned()];
    let (daemon2, _, _) = FakeDaemon::start("coder").await;
    let tmp2 = TempDir::new().unwrap();
    let mut running = start_bridge(&daemon2, &tmp2, config(Some(&other.url)), None);
    let result = tokio::time::timeout(WAIT, &mut running.task)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(result, Err(ChannelError::Config(ref m)) if m.contains("not registered")),
        "{result:?}"
    );

    // A multi-account daemon without any account lists `[]` and refuses the event stream
    // with 400 (seen with signal-cli 0.14): also a clean configuration failure.
    let empty = MockDaemon::start().await;
    {
        let mut m = empty.m();
        m.accounts.clear();
        m.reject_unknown_accounts = true;
    }
    let (daemon3, _, _) = FakeDaemon::start("coder").await;
    let tmp3 = TempDir::new().unwrap();
    let mut running = start_bridge(&daemon3, &tmp3, config(Some(&empty.url)), None);
    let result = tokio::time::timeout(WAIT, &mut running.task)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(result, Err(ChannelError::Config(ref m)) if m.contains("not registered")),
        "{result:?}"
    );
}

#[test]
fn account_missing_needs_proof() {
    let list = json!([{ "number": "+15550001111" }]);
    assert!(!account_missing(&list, "+1 555 000-1111", false));
    assert!(account_missing(&list, "+15550002222", false));
    assert!(!account_missing(&json!([]), ME, false));
    assert!(account_missing(&json!([]), ME, true));
    assert!(!account_missing(&json!({ "error": 1 }), ME, true));
}
