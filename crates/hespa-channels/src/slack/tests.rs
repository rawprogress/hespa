use super::*;

fn test_config(allowed: Vec<&str>) -> SlackConfig {
    SlackConfig {
        bot_token_env: "HESPA_SLACK_BOT_TOKEN".to_owned(),
        app_token_env: "HESPA_SLACK_APP_TOKEN".to_owned(),
        allowed_channel_ids: allowed.into_iter().map(str::to_owned).collect(),
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: true,
    }
}

fn seed_bot() -> (Bot, Session) {
    let bot_id = Uuid::new_v4();
    let sid = Uuid::new_v4();
    let bot: Bot = serde_json::from_value(json!({
        "id": bot_id,
        "name": "coder",
        "engine": "claude_code",
        "model": null,
        "effort": "default",
        "auth_mode": { "kind": "subscription" },
        "workspace_path": "/tmp/ws",
        "persona": "",
        "permissions": "manual",
        "created_at": "2026-12-06T00:00:00Z"
    }))
    .expect("bot json");
    let session: Session = serde_json::from_value(json!({
        "id": sid,
        "bot_id": bot_id,
        "kind": "main",
        "engine_session_id": Uuid::new_v4(),
        "title": "Main",
        "status": "idle",
        "parent_id": null,
        "worktree_path": null,
        "unread_count": 0,
        "last_seq": 0,
        "created_at": "2026-12-06T00:00:00Z",
        "updated_at": "2026-12-06T00:00:00Z"
    }))
    .expect("session json");
    (bot, session)
}

#[test]
fn strip_slack_mentions_and_route_bots() {
    assert_eq!(
        strip_slack_mentions("<@U12345> @reviewer check PR"),
        "@reviewer check PR"
    );
    assert_eq!(strip_slack_mentions("<@U12345>: /bots"), "/bots");
    assert_eq!(
        parse_bot_routing("<@U12345> @reviewer audit auth", "coder"),
        ("reviewer", "audit auth")
    );
    assert_eq!(
        parse_bot_routing("<@U12345> run tests", "coder"),
        ("coder", "run tests")
    );
    assert_eq!(
        parse_command("<@U12345> /goal status"),
        Some(SlackCommand::Goal {
            arg: "status".to_owned()
        })
    );
}

#[test]
fn file_share_messages_collect_every_downloadable_file() {
    let raw = json!({
            "envelope_id": "env-9",
            "type": "events_api",
            "payload": {
                "event": {
                    "type": "message",
                    "subtype": "file_share",
                    "channel": "D123",
                    "user": "U42",
                    "text": "",
                    "ts": "1700000000.000200",
                    "files": [
                        {
                            "name": "audio_message.m4a",
                            "mimetype": "audio/mp4",
                            "size": 2048,
                            "url_private_download": "https://files.slack.com/files-pri/T1-F1/download/audio_message.m4a"
                        },
                        {
                            "name": "spec.pdf",
                            "mimetype": "application/pdf",
                            "url_private": "https://files.slack.com/files-pri/T1-F2/spec.pdf"
                        }
                    ]
                }
            }
        })
        .to_string();
    let (_, ev, _) = parse_socket_envelope(&raw);
    let Some(SlackSocketEvent::Message(m)) = ev else {
        panic!("expected a message event");
    };
    assert_eq!(m.files.len(), 2);
    assert_eq!(m.files[0].name, "audio_message.m4a");
    assert_eq!(m.files[0].size, 2048);
    assert!(m.files[0].url.ends_with("/download/audio_message.m4a"));
    assert_eq!(m.files[1].name, "spec.pdf");
    assert_eq!(m.files[1].mimetype.as_deref(), Some("application/pdf"));
}

#[test]
fn parse_socket_envelopes_for_events_interactive_and_disconnect() {
    let events_json = json!({
        "envelope_id": "env-1",
        "type": "events_api",
        "payload": {
            "event": {
                "type": "app_mention",
                "channel": "C123",
                "user": "U42",
                "text": "<@UBOT> run cargo test",
                "ts": "1700000000.000100"
            }
        }
    })
    .to_string();
    let (env_id, ev, reconnect) = parse_socket_envelope(&events_json);
    assert_eq!(env_id.as_deref(), Some("env-1"));
    assert!(!reconnect);
    assert!(matches!(
        ev,
        Some(SlackSocketEvent::Message(ref m))
            if m.channel_id == "C123" && m.ts == "1700000000.000100"
    ));
    assert_eq!(build_envelope_ack("env-1"), r#"{"envelope_id":"env-1"}"#);

    // Bot messages are ignored to avoid loops.
    let bot_echo = json!({
        "envelope_id": "env-2",
        "type": "events_api",
        "payload": {
            "event": {
                "type": "message",
                "channel": "C123",
                "bot_id": "B999",
                "text": "my own reply",
                "ts": "1700000001.000100"
            }
        }
    })
    .to_string();
    let (env_id2, ev2, _) = parse_socket_envelope(&bot_echo);
    assert_eq!(env_id2.as_deref(), Some("env-2"));
    assert!(ev2.is_none());

    // Interactive block_actions envelope.
    let sid = Uuid::new_v4();
    let val = encode_perm_value(SlackPermAction::Once, sid, "req-7");
    let interactive_json = json!({
        "envelope_id": "env-3",
        "type": "interactive",
        "payload": {
            "type": "block_actions",
            "channel": { "id": "C123" },
            "user": { "id": "U42" },
            "message": { "ts": "1700000002.000200", "text": "Permission requested: bash" },
            "actions": [
                { "action_id": "hespa_perm_once", "value": val }
            ]
        }
    })
    .to_string();
    let (env_id3, ev3, _) = parse_socket_envelope(&interactive_json);
    assert_eq!(env_id3.as_deref(), Some("env-3"));
    assert!(matches!(
        ev3,
        Some(SlackSocketEvent::BlockAction(ref a))
            if a.channel_id == "C123" && a.message_ts.as_deref() == Some("1700000002.000200")
    ));

    // Disconnect envelope triggers clean reconnect.
    let disc = json!({ "type": "disconnect", "reason": "refresh_requested" }).to_string();
    let (_, _, should_reconnect) = parse_socket_envelope(&disc);
    assert!(should_reconnect);
}

#[test]
fn permission_blocks_encode_and_decode_roundtrip() {
    let sid = Uuid::new_v4();
    let blocks =
        build_permission_blocks("Allow bash?", sid, "perm:42:x", Some("Always allow Bash"));
    let elements = blocks[1]["elements"].as_array().expect("elements");
    assert_eq!(elements.len(), 3);
    let once_val = elements[0]["value"].as_str().expect("once value");
    let decoded = decode_perm_value(once_val).expect("decode");
    assert_eq!(decoded.action, SlackPermAction::Once);
    assert_eq!(decoded.session_id, sid);
    assert_eq!(decoded.request_id, "perm:42:x");
}

#[tokio::test]
async fn slack_permission_click_responds_and_clears_buttons() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (slack_out_tx, mut slack_out_rx) = mpsc::channel(16);
    let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
    state.connected = true;
    let (bot, session) = seed_bot();
    let sid = session.id;
    state
        .handle_server_frame(ServerFrame::BotCreated {
            bot,
            main_session: session,
        })
        .await;
    state.bots_loaded = true;

    // User sends message in channel C123 -> threaded reply target.
    state
        .handle_slack_message(SlackInboundMessage {
            channel_id: "C123".to_owned(),
            channel_type: Some("channel".to_owned()),
            user_id: "U1".to_owned(),
            text: "<@UBOT> run cargo test".to_owned(),
            ts: "1700.001".to_owned(),
            thread_ts: None,
            addressed: true,
            files: Vec::new(),
        })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == sid
    ));
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SendMessage { session_id, ref text, .. })
            if session_id == sid && text == "run cargo test"
    ));

    // PermissionRequest emits Block Kit prompt in the thread.
    let perm_ev: SessionEvent = serde_json::from_value(json!({
        "session_id": sid,
        "seq": 2,
        "ts": "2026-12-06T00:00:01Z",
        "payload": {
            "kind": "permission_request",
            "request_id": "req-9",
            "tool_name": "Bash",
            "tool_use_id": "tu-1",
            "description": "Run cargo test",
            "input": { "command": "cargo test" }
        }
    }))
    .expect("perm event json");
    state
        .handle_server_frame(ServerFrame::Event { event: perm_ev })
        .await;
    assert!(matches!(
        slack_out_rx.try_recv().ok(),
        Some(SlackOutbound::PermissionPrompt {
            ref channel_id,
            ref thread_ts,
            ref request_id,
            ..
        }) if channel_id == "C123"
            && thread_ts.as_deref() == Some("1700.001")
            && request_id == "req-9"
    ));

    // User clicks Allow Once button -> RespondPermission + UpdateMessage clearing buttons!
    state
        .handle_block_action(SlackBlockAction {
            channel_id: "C123".to_owned(),
            message_ts: Some("1700.002".to_owned()),
            message_text: Some("Permission requested: Bash".to_owned()),
            user_id: "U1".to_owned(),
            action_id: "hespa_perm_once".to_owned(),
            value: encode_perm_value(SlackPermAction::Once, sid, "req-9"),
        })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RespondPermission {
            session_id,
            ref request_id,
            behavior: PermissionBehavior::AllowOnce,
        }) if session_id == sid && request_id == "req-9"
    ));
    assert!(matches!(
        slack_out_rx.try_recv().ok(),
        Some(SlackOutbound::UpdateMessage {
            ref channel_id,
            ref ts,
            ref blocks,
            ..
        }) if channel_id == "C123"
            && ts == "1700.002"
            && blocks.as_array().is_some_and(|arr| arr.len() == 1 && arr[0]["type"] == "section")
    ));
}

#[tokio::test]
async fn slack_dm_pairing_fail_closed_and_live_allowlist() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (slack_out_tx, mut slack_out_rx) = mpsc::channel(16);
    let mut state = SlackBridgeState::new(test_config(vec![]), ws_out_tx, slack_out_tx);
    state.connected = true;
    let (bot, session) = seed_bot();
    let sid = session.id;
    state
        .handle_server_frame(ServerFrame::BotCreated {
            bot,
            main_session: session,
        })
        .await;
    state.bots_loaded = true;

    let dm = SlackInboundMessage {
        channel_id: "D999".to_owned(),
        channel_type: Some("im".to_owned()),
        user_id: "U77".to_owned(),
        text: "hi there".to_owned(),
        ts: "1700.010".to_owned(),
        thread_ts: None,
        addressed: true,
        files: Vec::new(),
    };

    state.handle_slack_message(dm.clone()).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Slack,
            ref external_id,
            ..
        }) if external_id == "D999"
    ));
    assert!(ws_out_rx.try_recv().is_err());

    let code_entry: hespa_proto::ChannelPairingCode = serde_json::from_value(json!({
        "code": "SLK45678",
        "channel": "slack",
        "external_id": "D999",
        "display_name": "slack:U77",
        "created_at": "2026-12-06T00:00:00Z",
        "expires_at": "2026-12-06T01:00:00Z"
    }))
    .expect("pairing code json");
    state
        .handle_server_frame(ServerFrame::PairingCodes {
            codes: vec![code_entry],
        })
        .await;
    assert!(matches!(
        slack_out_rx.try_recv().ok(),
        Some(SlackOutbound::Message { ref channel_id, ref text, .. })
            if channel_id == "D999" && text.contains("hespa pairing approve slack SLK45678")
    ));

    state
        .handle_server_frame(ServerFrame::PairingResolved {
            code: "SLK45678".to_owned(),
            approved: true,
            channel: ChannelKind::Slack,
            external_id: "D999".to_owned(),
            persisted: true,
            persist_error: None,
        })
        .await;
    assert!(state.config.allowed_channel_ids.iter().any(|c| c == "D999"));
    let _ = slack_out_rx.try_recv();

    state.handle_slack_message(dm).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == sid
    ));
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SendMessage { session_id, ref text, .. })
            if session_id == sid && text == "hi there"
    ));
}

/// Slack sends a mention in a channel as `message` and `app_mention`: one turn.
#[tokio::test]
async fn a_mention_delivered_twice_makes_one_turn() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (slack_out_tx, _slack_out_rx) = mpsc::channel(16);
    let mut state = SlackBridgeState::new(test_config(vec!["C100"]), ws_out_tx, slack_out_tx);
    state.connected = true;
    let (bot, session) = seed_bot();
    state
        .handle_server_frame(ServerFrame::BotCreated {
            bot,
            main_session: session,
        })
        .await;
    state.bots_loaded = true;
    let msg = SlackInboundMessage {
        channel_id: "C100".to_owned(),
        channel_type: Some("channel".to_owned()),
        user_id: "U77".to_owned(),
        text: "<@UBOT> run the tests".to_owned(),
        ts: "1700.020".to_owned(),
        thread_ts: None,
        addressed: true,
        files: Vec::new(),
    };
    state.handle_slack_message(msg.clone()).await;
    state.handle_slack_message(msg.clone()).await;
    // A new message with the same text is a new turn.
    state
        .handle_slack_message(SlackInboundMessage {
            ts: "1700.021".to_owned(),
            ..msg
        })
        .await;
    let mut sends = 0;
    while let Ok(frame) = ws_out_rx.try_recv() {
        if matches!(frame, ClientFrame::SendMessage { .. }) {
            sends += 1;
        }
    }
    assert_eq!(sends, 2);
}

#[tokio::test]
async fn slack_api_retries_http_429_with_retry_after() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock slack server");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
        for attempt in 0..2usize {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let resp = if attempt == 0 {
                let body = r#"{"ok":false,"error":"ratelimited"}"#;
                format!(
                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0.05\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else {
                let body = r#"{"ok":true,"ts":"1700.999"}"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            sock.write_all(resp.as_bytes()).await.expect("write");
        }
    });

    let api = SlackApi::with_base_url(
        SlackToken("xoxb-test".to_owned()),
        SlackToken("xapp-test".to_owned()),
        format!("http://{addr}"),
    )
    .expect("api");
    let ts = api
        .post_message("C123", None, "hello slack")
        .await
        .expect("should succeed after 429 retry");
    assert_eq!(ts.as_deref(), Some("1700.999"));
    server.await.expect("server");
}

#[tokio::test]
async fn slack_formats_antigravity_bot_and_engine_availability() {
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
    let (slack_out_tx, _slack_out_rx) = mpsc::channel(16);
    let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
    state.connected = true;

    let bot_id = Uuid::new_v4();
    let bot: Bot = serde_json::from_value(json!({
        "id": bot_id,
        "name": "scout",
        "engine": "antigravity",
        "model": null,
        "effort": "default",
        "auth_mode": { "kind": "subscription" },
        "workspace_path": "/tmp/ws",
        "persona": "",
        "permissions": "manual",
        "created_at": "2026-12-06T00:00:00Z"
    }))
    .expect("antigravity bot json");
    let session: Session = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "bot_id": bot_id,
        "kind": "main",
        "engine_session_id": Uuid::new_v4(),
        "title": "Main",
        "status": "idle",
        "parent_id": null,
        "worktree_path": null,
        "unread_count": 0,
        "last_seq": 0,
        "created_at": "2026-12-06T00:00:00Z",
        "updated_at": "2026-12-06T00:00:00Z"
    }))
    .expect("session json");

    state
        .handle_server_frame(ServerFrame::HelloAck {
            protocol_version: hespa_proto::PROTOCOL_VERSION,
            min_protocol_version: 1,
            daemon_version: "0.4.0".to_owned(),
            claude_version: None,
            host_name: "devbox".to_owned(),
            engines: vec![EngineAvailability {
                acp_presets: Vec::new(),
                engine: hespa_proto::EngineKind::Antigravity,
                available: true,
                version: Some("1.5.25".to_owned()),
                logged_in: true,
                models: Vec::new(),
            }],
            active_goals: Vec::new(),
            active_loops: Vec::new(),
            kanban_open_count: 0,
            hooks_count: 0,
            config_issues: Vec::new(),
            features: Vec::new(),
        })
        .await;
    state
        .handle_server_frame(ServerFrame::BotCreated {
            bot,
            main_session: session,
        })
        .await;

    assert!(state.format_bots_list().contains("Antigravity CLI"));
    assert!(state.format_status("C1").contains("Antigravity CLI"));
}

#[tokio::test]
async fn slack_sends_task_lines_but_never_subagent_steps() {
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
    let (slack_out_tx, mut slack_out_rx) = mpsc::channel(16);
    let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
    let sid = Uuid::new_v4();
    state
        .session_origin_target
        .insert(sid, SlackTarget::channel_only("C123"));

    for event in crate::common::subagent_task_test_events(sid) {
        state
            .handle_server_frame(ServerFrame::Event { event })
            .await;
    }
    let mut sent = Vec::new();
    while let Ok(out) = slack_out_rx.try_recv() {
        match out {
            SlackOutbound::Message {
                channel_id, text, ..
            } => {
                assert_eq!(channel_id, "C123");
                sent.push(text);
            }
            other => panic!("unexpected outbound {other:?}"),
        }
    }
    assert_eq!(sent, crate::common::SUBAGENT_TASK_TEST_LINES);
}

fn perm_events(sid: Uuid) -> (SessionEvent, SessionEvent) {
    let request: SessionEvent = serde_json::from_value(json!({
        "seq": 6,
        "session_id": sid,
        "ts": "2026-12-06T00:00:02Z",
        "payload": {
            "kind": "permission_request",
            "request_id": "req-5",
            "tool_use_id": null,
            "tool_name": "Bash",
            "description": "run tests",
            "input": {"command": "cargo test"}
        }
    }))
    .expect("event");
    let decision: SessionEvent = serde_json::from_value(json!({
        "seq": 7,
        "session_id": sid,
        "ts": "2026-12-06T00:00:03Z",
        "payload": {
            "kind": "permission_decision",
            "request_id": "req-5",
            "behavior": {"kind": "reject", "reason": null}
        }
    }))
    .expect("event");
    (request, decision)
}

fn dead_letter_for(target: &str) -> Box<DeadLetter> {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut queue = OutboundQueue::with_path(tmp.path().join("q.jsonl"), 1, |t| vec![t.to_owned()]);
    let id = queue
        .enqueue(
            OutboundItem::message(target, None, "nightly report"),
            0,
            None,
            "HTTP 502",
        )
        .expect("queued");
    match queue.mark_failed(id, 10, 0, None, "HTTP 502") {
        RetryOutcome::DeadLettered(dead) => dead,
        other => panic!("expected dead letter, got {other:?}"),
    }
}

#[tokio::test]
async fn slack_bridge_drops_resolved_prompts_and_surfaces_dead_letters() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (slack_out_tx, mut slack_out_rx) = mpsc::channel(16);
    let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
    let sid = Uuid::new_v4();
    state
        .session_origin_target
        .insert(sid, SlackTarget::channel_only("C123"));
    let (request, decision) = perm_events(sid);

    state
        .handle_server_frame(ServerFrame::Event { event: request })
        .await;
    assert!(matches!(
        slack_out_rx.try_recv().ok(),
        Some(SlackOutbound::PermissionPrompt { ref request_id, .. }) if request_id == "req-5"
    ));
    state
        .handle_server_frame(ServerFrame::Event { event: decision })
        .await;
    assert!(matches!(
        slack_out_rx.try_recv().ok(),
        Some(SlackOutbound::DropPermissionPrompt { ref request_id }) if request_id == "req-5"
    ));
    state
        .handle_internal_event(SlackInternal::PermissionMessageSent {
            request_id: "req-5".to_owned(),
            channel_id: "C123".to_owned(),
            ts: "17.5".to_owned(),
            prompt_text: "Allow Bash?".to_owned(),
        })
        .await;
    assert!(matches!(
        slack_out_rx.try_recv().ok(),
        Some(SlackOutbound::UpdateMessage { ref ts, ref text, .. })
            if ts == "17.5" && text.contains("Denied")
    ));

    state
        .handle_internal_event(SlackInternal::DeadLetter(dead_letter_for("C123")))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::ReportOutboundDeadLetter { channel: ChannelKind::Slack, ref target, ref bot, .. })
            if target == "C123" && bot.as_deref() == Some("coder")
    ));
}

#[tokio::test]
async fn slack_post_chunks_reports_delivered_count_on_failure() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let script = [
            ("HTTP/1.1 200 OK", r#"{"ok":true,"ts":"1.1"}"#),
            (
                "HTTP/1.1 200 OK",
                r#"{"ok":false,"error":"channel_not_found"}"#,
            ),
        ];
        for (status, body) in script {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 65_536];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "{status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        }
    });
    let api = SlackApi::with_base_url(
        SlackToken("xoxb-test".to_owned()),
        SlackToken("xapp-test".to_owned()),
        format!("http://{addr}"),
    )
    .expect("api");
    let chunks = vec!["one".to_owned(), "two".to_owned(), "three".to_owned()];
    let err = api
        .post_chunks("C123", None, &chunks, None)
        .await
        .expect_err("second chunk fails");
    assert_eq!(err.delivered, 1);
    assert!(err.error.to_string().contains("channel_not_found"));
    server.await.expect("server");
}

fn slack_prompt_state() -> (
    SlackBridgeState,
    mpsc::Receiver<ClientFrame>,
    mpsc::Receiver<SlackOutbound>,
    Uuid,
) {
    let (ws_out_tx, ws_out_rx) = mpsc::channel(64);
    let (slack_out_tx, slack_out_rx) = mpsc::channel(64);
    let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
    let sid = Uuid::new_v4();
    state.session_origin_target.insert(
        sid,
        SlackTarget::new("C123", Some("1700000000.000100".to_owned())),
    );
    (state, ws_out_rx, slack_out_rx, sid)
}

fn slack_msg(text: &str, ts: &str, thread_ts: Option<&str>) -> SlackInboundMessage {
    SlackInboundMessage {
        channel_id: "C123".to_owned(),
        channel_type: Some("channel".to_owned()),
        user_id: "U1".to_owned(),
        text: text.to_owned(),
        ts: ts.to_owned(),
        thread_ts: thread_ts.map(str::to_owned),
        addressed: true,
        files: Vec::new(),
    }
}

fn slack_press(value: &str, ts: &str) -> SlackBlockAction {
    SlackBlockAction {
        channel_id: "C123".to_owned(),
        message_ts: Some(ts.to_owned()),
        message_text: None,
        user_id: "U1".to_owned(),
        action_id: "hespa_prompt_0_0".to_owned(),
        value: value.to_owned(),
    }
}

/// Sends a prompt event and confirms its delivery; returns the fallback text and blocks.
async fn slack_post_prompt(
    state: &mut SlackBridgeState,
    out_rx: &mut mpsc::Receiver<SlackOutbound>,
    event: SessionEvent,
    ts: &str,
) -> (String, Value) {
    state
        .handle_server_frame(ServerFrame::Event { event })
        .await;
    let Some(SlackOutbound::PermissionPrompt {
        channel_id,
        thread_ts,
        request_id,
        fallback_text,
        blocks,
    }) = out_rx.try_recv().ok()
    else {
        panic!("expected a Block Kit prompt");
    };
    assert_eq!(channel_id, "C123");
    assert_eq!(thread_ts.as_deref(), Some("1700000000.000100"));
    state
        .handle_internal_event(SlackInternal::PermissionMessageSent {
            request_id,
            channel_id,
            ts: ts.to_owned(),
            prompt_text: fallback_text.clone(),
        })
        .await;
    (fallback_text, blocks)
}

fn button_values(blocks: &Value) -> Vec<String> {
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "actions")
        .flat_map(|b| b["elements"].as_array().cloned().unwrap_or_default())
        .filter_map(|e| e["value"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn slack_questions_buttons_and_thread_text_replies() {
    use crate::interactive::fixtures;
    let (mut state, mut ws_out_rx, mut out_rx, sid) = slack_prompt_state();
    let thread = Some("1700000000.000100");

    let (text, blocks) = slack_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::ask_event(sid, 1, "req-q"),
        "1700000000.000200",
    )
    .await;
    assert!(text.starts_with("*The agent has questions*"));
    assert_eq!(blocks[0]["type"], "section");
    assert_eq!(blocks[1]["type"], "actions");
    let values = button_values(&blocks);
    assert_eq!(values.len(), 2);
    assert_eq!(blocks[1]["elements"][1]["text"]["text"], "Q1: Blue");
    assert_ne!(
        blocks[1]["elements"][0]["action_id"],
        blocks[1]["elements"][1]["action_id"]
    );

    // A top-level channel message starts its own thread: not an answer.
    assert!(
        !state
            .try_answer_prompt(&slack_msg("hello", "1700000000.000300", None), "hello")
            .await
    );

    // Button, then a thread reply answering the rest.
    state
        .handle_block_action(slack_press(&values[1], "1700000000.000200"))
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(SlackOutbound::UpdateMessage { ref ts, ref text, ref blocks, .. })
            if ts == "1700000000.000200" && text.contains("1. Color: Blue")
                && blocks.as_array().is_some_and(|b| b.len() == 1)
    ));
    assert!(ws_out_rx.try_recv().is_err());
    state
        .handle_slack_message(slack_msg("2: 2", "1700000000.000400", thread))
        .await;
    let Some(ClientFrame::AnswerQuestion { answers, .. }) = ws_out_rx.try_recv().ok() else {
        panic!("expected AnswerQuestion");
    };
    assert_eq!(answers["Which color?"], "Blue");
    assert_eq!(answers["Which toppings?"], "Ham");
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(SlackOutbound::UpdateMessage { ref text, ref blocks, .. })
            if text.contains("*Answered:*") && blocks.as_array().is_some_and(|b| b.len() == 1)
    ));
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(SlackOutbound::Message { ref text, ref thread_ts, .. })
            if text == "Answer sent." && thread_ts.as_deref() == thread
    ));
    assert!(
        !state
            .try_answer_prompt(&slack_msg("thanks", "1700000000.000500", thread), "thanks")
            .await
    );
}

#[tokio::test]
async fn slack_plan_review_cancel_and_always() {
    use crate::interactive::fixtures;
    let (mut state, mut ws_out_rx, mut out_rx, sid) = slack_prompt_state();
    let thread = Some("1700000000.000100");

    let (_, blocks) = slack_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::plan_event(sid, 1, "req-p"),
        "1700000000.000200",
    )
    .await;
    let values = button_values(&blocks);
    assert_eq!(values.len(), 3);
    assert_eq!(blocks[1]["elements"][0]["style"], "primary");
    assert_eq!(blocks[1]["elements"][2]["text"]["text"], "Keep planning");
    state
        .handle_block_action(slack_press(&values[2], "1700000000.000200"))
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(SlackOutbound::UpdateMessage { ref text, .. }) if text.contains("*Keep planning:*")
    ));
    state
        .handle_slack_message(slack_msg("Use a feature flag", "1700000000.000300", thread))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RespondPermission { behavior: PermissionBehavior::Reject { reason: Some(ref r) }, .. })
            if r == "Use a feature flag"
    ));
    while out_rx.try_recv().is_ok() {}

    let _ = slack_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::ask_event(sid, 2, "req-c"),
        "1700000000.000600",
    )
    .await;
    state
        .handle_server_frame(ServerFrame::Event {
            event: fixtures::cancelled_event(sid, 3, "req-c"),
        })
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(SlackOutbound::UpdateMessage { ref ts, ref text, ref blocks, .. })
            if ts == "1700000000.000600" && text.ends_with("Withdrawn (interrupted).")
                && blocks.as_array().is_some_and(|b| b.len() == 1)
    ));

    let (_, blocks) = slack_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::bash_event(sid, 4, "req-a", false),
        "1700000000.000700",
    )
    .await;
    assert_eq!(button_values(&blocks).len(), 2);
    let (_, blocks) = slack_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::bash_event(sid, 5, "req-b", true),
        "1700000000.000800",
    )
    .await;
    assert_eq!(
        blocks[1]["elements"][1]["text"]["text"],
        "Always allow Bash(npm test:*)"
    );
}

#[tokio::test]
async fn slack_needs_lists_with_blocks_and_acts() {
    use hespa_proto::NeedsYouAction;

    assert_eq!(
        parse_command("/needs"),
        Some(SlackCommand::Needs { arg: String::new() })
    );
    let (mut state, mut ws_out_rx, mut out_rx, _sid) = slack_prompt_state();
    state.connected = true;
    state
        .handle_slack_message(slack_msg("/needs", "1700.010", None))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::ListNeedsYou {
            include_remote: false
        })
    ));
    let snapshot = crate::needs::sample_needs_snapshot();
    state
        .handle_server_frame(ServerFrame::NeedsYou {
            snapshot: snapshot.clone(),
        })
        .await;
    let Some(SlackOutbound::BlocksMessage {
        channel_id,
        fallback_text,
        blocks,
        ..
    }) = out_rx.try_recv().ok()
    else {
        panic!("expected the /needs list with Block Kit buttons");
    };
    assert_eq!(channel_id, "C123");
    assert!(fallback_text.contains("`perm:11111111`"));
    let blocks = blocks.as_array().cloned().unwrap_or_default();
    assert_eq!(blocks.len(), 4, "section + one actions block per item");
    let ack = blocks[2]["elements"][0]["value"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert_eq!(blocks[2]["elements"][0]["text"]["text"], "2 Ack");

    state
        .handle_block_action(slack_press(&ack, "1700.011"))
        .await;
    let kanban_id = snapshot.items[1].id.clone();
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::NeedsYouAct { ref item_id, action: NeedsYouAction::Ack, .. })
            if *item_id == kanban_id
    ));
    state
        .handle_server_frame(ServerFrame::NeedsYouActed {
            item_id: kanban_id,
            host: None,
            detail: "Acknowledged.".to_owned(),
        })
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(SlackOutbound::Message { ref channel_id, ref text, .. })
            if channel_id == "C123" && text.ends_with("Acknowledged.")
    ));
}

fn sl_text(channel_id: &str, user: &str, text: &str, ts: &str) -> SlackInboundMessage {
    SlackInboundMessage {
        channel_id: channel_id.to_owned(),
        channel_type: Some(
            if channel_id.starts_with('D') {
                "im"
            } else {
                "channel"
            }
            .to_owned(),
        ),
        user_id: user.to_owned(),
        text: text.to_owned(),
        ts: ts.to_owned(),
        thread_ts: None,
        addressed: true,
        files: Vec::new(),
    }
}

fn sl_next_sent_session(ws_out_rx: &mut mpsc::Receiver<ClientFrame>) -> Option<Uuid> {
    while let Ok(frame) = ws_out_rx.try_recv() {
        if let ClientFrame::SendMessage { session_id, .. } = frame {
            return Some(session_id);
        }
    }
    None
}

fn sl_digests(slack_out_rx: &mut mpsc::Receiver<SlackOutbound>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Ok(item) = slack_out_rx.try_recv() {
        if let SlackOutbound::InboxDigest { channel_id, text } = item {
            out.push((channel_id, text));
        }
    }
    out
}

#[tokio::test]
async fn slack_routes_pick_bot_per_channel_user_and_pin_sessions() {
    use crate::common::route_fixtures::{bot, route, session};
    let sl = ChannelKind::Slack;
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(64);
    let (slack_out_tx, _slack_out_rx) = mpsc::channel(64);
    let mut state =
        SlackBridgeState::new(test_config(vec!["C100", "D200"]), ws_out_tx, slack_out_tx)
            .with_routes(vec![
                route(
                    sl,
                    "C100",
                    None,
                    Some("research"),
                    Some("weekly report"),
                    false,
                ),
                route(sl, "C100", Some("U7"), Some("ops"), Some("main"), false),
            ]);
    state.connected = true;
    let mut mains = HashMap::new();
    let mut weekly_id = Uuid::nil();
    for name in ["coder", "research", "ops"] {
        let b = bot(name);
        let main = session(b.id, "main", "Main");
        mains.insert(name, main.id);
        let mut sessions = vec![main.clone()];
        if name == "research" {
            let weekly = session(b.id, "thread", "Weekly Report");
            weekly_id = weekly.id;
            sessions.insert(0, weekly);
        }
        let bot_id = b.id;
        state
            .handle_server_frame(ServerFrame::BotCreated {
                bot: b,
                main_session: main,
            })
            .await;
        state
            .handle_server_frame(ServerFrame::Sessions { bot_id, sessions })
            .await;
    }
    state.bots_loaded = true;
    while ws_out_rx.try_recv().is_ok() {}

    state
        .handle_slack_message(sl_text("C100", "U8", "status?", "1.1"))
        .await;
    assert_eq!(sl_next_sent_session(&mut ws_out_rx), Some(weekly_id));
    state
        .handle_slack_message(sl_text("C100", "U7", "deploy", "1.2"))
        .await;
    assert_eq!(sl_next_sent_session(&mut ws_out_rx), Some(mains["ops"]));
    state
        .handle_slack_message(sl_text("C100", "U8", "@coder hi", "1.3"))
        .await;
    assert_eq!(sl_next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
    state
        .handle_slack_message(sl_text("D200", "U8", "hello", "1.4"))
        .await;
    assert_eq!(sl_next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
    state
        .handle_slack_message(sl_text("C100", "U8", "/main", "1.5"))
        .await;
    state
        .handle_slack_message(sl_text("C100", "U8", "back to main", "1.6"))
        .await;
    assert_eq!(
        sl_next_sent_session(&mut ws_out_rx),
        Some(mains["research"])
    );
}

#[tokio::test]
async fn slack_channel_delivery_is_fail_closed_and_inbox_push_respects_routes() {
    use crate::common::route_fixtures::{delivery, postfach_item, route};
    let sl = ChannelKind::Slack;
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
    let (slack_out_tx, mut out_rx) = mpsc::channel(16);
    let mut cfg = test_config(vec!["C100", "D200", "D300"]);
    cfg.push_postfach = false;
    let mut state = SlackBridgeState::new(cfg, ws_out_tx, slack_out_tx);
    let bot_id = Uuid::new_v4();

    // Allowlisted channel: delivered even with push_postfach = false (escaped mrkdwn).
    let mut targeted = delivery(sl, Some("C100"), bot_id);
    targeted.text = "ping <!channel> & done".to_owned();
    state
        .handle_server_frame(ServerFrame::ChannelDelivery { delivery: targeted })
        .await;
    let sent = sl_digests(&mut out_rx);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "C100");
    assert!(sent[0].1.starts_with("*Morning briefing*"));
    assert!(sent[0].1.contains("ping &lt;!channel&gt; &amp; done"));

    // Not allowlisted or another channel kind: dropped.
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(sl, Some("C999"), bot_id),
        })
        .await;
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(ChannelKind::Discord, Some("C100"), bot_id),
        })
        .await;
    assert!(sl_digests(&mut out_rx).is_empty());

    // No channel: the Inbox targets (DM channels `D...`).
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(sl, None, bot_id),
        })
        .await;
    let targets: Vec<String> = sl_digests(&mut out_rx)
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(targets, vec!["D200".to_owned(), "D300".to_owned()]);

    // Inbox pushes: none when push_postfach = false or push = false.
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    state.config.push_postfach = true;
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: false,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    assert!(sl_digests(&mut out_rx).is_empty());

    // Default: DMs only, never the shared channel.
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    let sent = sl_digests(&mut out_rx);
    assert_eq!(
        sent.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(),
        vec!["D200", "D300"]
    );
    assert!(sent[0].1.contains("Nightly build green"));

    // `inbox = true` routes replace the DM default (non-allowlisted ones are skipped).
    let mut state = state.with_routes(vec![
        route(sl, "C100", None, None, None, true),
        route(sl, "C555", None, None, None, true),
    ]);
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    let targets: Vec<String> = sl_digests(&mut out_rx)
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(targets, vec!["C100".to_owned()]);
}

#[tokio::test]
async fn shutdown_sends_the_queued_daemon_frames_and_closes_with_a_handshake() {
    use crate::common::daemon_ws_tests::{recording_daemon, tail};

    let (url, daemon) = recording_daemon().await;
    let (out_tx, out_rx) = mpsc::channel(16);
    let (ev_tx, mut ev_rx) = mpsc::channel(64);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let supervisor = spawn_ws_supervisor(url, None, out_rx, ev_tx, shutdown_rx);
    let wait = std::time::Duration::from_secs(5);
    loop {
        match tokio::time::timeout(wait, ev_rx.recv()).await.unwrap() {
            Some(WsBridgeEvent::Connected) => break,
            Some(_) => {}
            None => panic!("supervisor stopped before connecting"),
        }
    }

    // The bridge's last frame, then shutdown right away.
    out_tx
        .send(ClientFrame::Interrupt {
            session_id: uuid::Uuid::new_v4(),
        })
        .await
        .unwrap();
    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(wait, supervisor)
        .await
        .unwrap()
        .unwrap();

    let seen = tokio::time::timeout(wait, daemon).await.unwrap().unwrap();
    assert_eq!(seen.first().map(String::as_str), Some("hello"));
    assert_eq!(tail(&seen), ["interrupt", "close"]);
}

#[tokio::test]
async fn slack_replies_follow_the_origin_of_each_turn() {
    use crate::chat_core::testkit::{
        assistant_text, permission_request, turn_started, user_message,
    };
    use crate::common::route_fixtures::{bot, route, session};
    use hespa_proto::MessageOrigin;
    let here = || Some(MessageOrigin::channel(ChannelKind::Slack, "C100"));
    let replies = |rx: &mut mpsc::Receiver<SlackOutbound>| {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|o| {
                matches!(
                    o,
                    SlackOutbound::Message { .. } | SlackOutbound::PermissionPrompt { .. }
                )
            })
            .count()
    };
    for mirror in [false, true] {
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(64);
        let (slack_out_tx, mut out_rx) = mpsc::channel(64);
        let mut mirror_route = route(ChannelKind::Slack, "C100", None, None, None, false);
        mirror_route.mirror = mirror;
        let mut state = SlackBridgeState::new(test_config(vec!["C100"]), ws_out_tx, slack_out_tx)
            .with_routes(vec![mirror_route]);
        state.connected = true;
        let b = bot("coder");
        let main = session(b.id, "main", "Main");
        let sid = main.id;
        state
            .handle_server_frame(ServerFrame::BotCreated {
                bot: b,
                main_session: main,
            })
            .await;
        state.bots_loaded = true;
        while ws_out_rx.try_recv().is_ok() {}

        state
            .handle_slack_message(sl_text("C100", "U8", "hello", "1.1"))
            .await;
        let origin = std::iter::from_fn(|| ws_out_rx.try_recv().ok()).find_map(|f| match f {
            ClientFrame::SendMessage { origin, .. } => Some(origin),
            _ => None,
        });
        assert_eq!(origin, Some(here()));
        let _ = replies(&mut out_rx);
        state
            .handle_session_event(turn_started(sid, 1, here()))
            .await;
        state
            .handle_session_event(assistant_text(sid, 2, "Hi."))
            .await;
        assert_eq!(replies(&mut out_rx), 1);

        state
            .handle_session_event(turn_started(sid, 3, Some(MessageOrigin::Local)))
            .await;
        state
            .handle_session_event(assistant_text(sid, 4, "Local."))
            .await;
        state
            .handle_session_event(permission_request(sid, 5, "req-local"))
            .await;
        assert_eq!(replies(&mut out_rx), if mirror { 2 } else { 0 });

        state
            .handle_session_event(turn_started(sid, 6, here()))
            .await;
        state
            .handle_session_event(assistant_text(sid, 7, "Back."))
            .await;
        assert_eq!(replies(&mut out_rx), 1);

        // A local message queued behind this turn does not take its remaining replies.
        state
            .handle_session_event(user_message(sid, 8, Some(MessageOrigin::Local)))
            .await;
        state
            .handle_session_event(assistant_text(sid, 9, "Still here."))
            .await;
        assert_eq!(replies(&mut out_rx), 1);
        state
            .handle_session_event(turn_started(sid, 10, Some(MessageOrigin::Local)))
            .await;
        state
            .handle_session_event(assistant_text(sid, 11, "Local again."))
            .await;
        assert_eq!(replies(&mut out_rx), usize::from(mirror));
    }
}

#[tokio::test]
async fn channel_messages_reach_the_bot_only_when_they_address_it() {
    use crate::common::route_fixtures::{bot, route, session};
    // Parsing: an `app_mention`, a `<@BOT>` tag or a thread under the bot's message
    // addresses it; plain channel text does not.
    let event = |text: &str, extra: Value| {
        let mut ev = json!({
            "type": "message", "channel": "C100", "channel_type": "channel",
            "user": "U7", "text": text, "ts": "1700.1"
        });
        if let (Some(ev), Some(extra)) = (ev.as_object_mut(), extra.as_object()) {
            ev.extend(extra.clone());
        }
        json!({
            "authorizations": [{ "user_id": "UBOT", "is_bot": true }],
            "event": ev
        })
    };
    let addressed = |payload: Value| parse_events_api_payload(&payload).map(|m| m.addressed);
    assert_eq!(addressed(event("lunch?", json!({}))), Some(false));
    assert_eq!(addressed(event("<@UBOT> run it", json!({}))), Some(true));
    assert_eq!(
        addressed(event("hi", json!({ "type": "app_mention" }))),
        Some(true)
    );
    assert_eq!(
        addressed(event(
            "more",
            json!({ "thread_ts": "1699.0", "parent_user_id": "UBOT" })
        )),
        Some(true)
    );

    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(64);
    let (slack_out_tx, _slack_out_rx) = mpsc::channel(64);
    let mut state =
        SlackBridgeState::new(test_config(vec!["C100", "D200"]), ws_out_tx, slack_out_tx);
    state.connected = true;
    let b = bot("coder");
    let main = session(b.id, "main", "Main");
    state
        .handle_server_frame(ServerFrame::BotCreated {
            bot: b,
            main_session: main,
        })
        .await;
    state.bots_loaded = true;
    while ws_out_rx.try_recv().is_ok() {}
    let sent = |rx: &mut mpsc::Receiver<ClientFrame>| -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|f| match f {
                ClientFrame::SendMessage { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    };
    let chatter = |channel: &str, text: &str, ts: &str| SlackInboundMessage {
        addressed: false,
        ..sl_text(channel, "U7", text, ts)
    };

    // Channel chatter is ignored; DMs are never gated.
    state
        .handle_slack_message(chatter("C100", "lunch?", "1.0"))
        .await;
    assert!(sent(&mut ws_out_rx).is_empty());
    state
        .handle_slack_message(chatter("D200", "direct", "1.1"))
        .await;
    assert_eq!(sent(&mut ws_out_rx), ["direct"]);

    // A mention engages the thread: follow-ups in it count as addressed.
    state
        .handle_slack_message(sl_text("C100", "U7", "<@UBOT> run the tests", "2.0"))
        .await;
    state
        .handle_slack_message(SlackInboundMessage {
            thread_ts: Some("2.0".to_owned()),
            ..chatter("C100", "and the linter", "2.1")
        })
        .await;
    state
        .handle_slack_message(chatter("C100", "@coder deploy", "3.0"))
        .await;
    assert_eq!(
        sent(&mut ws_out_rx),
        ["run the tests", "and the linter", "deploy"]
    );

    // `require_mention = false` opens the channel again.
    let mut state = state.with_routes(vec![ChannelRoute {
        require_mention: Some(false),
        ..route(ChannelKind::Slack, "C100", None, None, None, false)
    }]);
    state
        .handle_slack_message(chatter("C100", "lunch?", "4.0"))
        .await;
    assert_eq!(sent(&mut ws_out_rx), ["lunch?"]);
}
