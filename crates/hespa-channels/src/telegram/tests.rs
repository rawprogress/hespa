use super::*;

#[test]
fn bot_routing_parses_at_prefix_and_defaults() {
    assert_eq!(
        parse_bot_routing("@coder fix the failing test", "hespa"),
        ("coder", "fix the failing test")
    );
    assert_eq!(
        parse_bot_routing("@coder: check CI logs", "hespa"),
        ("coder", "check CI logs")
    );
    assert_eq!(
        parse_bot_routing("  @reviewer\nlook at this diff  ", "hespa"),
        ("reviewer", "look at this diff")
    );
    assert_eq!(
        parse_bot_routing("summarize today's notes", "hespa"),
        ("hespa", "summarize today's notes")
    );
    assert_eq!(
        parse_bot_routing("email me at alice@example.com", "hespa"),
        ("hespa", "email me at alice@example.com")
    );
    assert_eq!(parse_bot_routing("@coder", "hespa"), ("coder", ""));
    assert_eq!(parse_bot_routing("@ hello", "hespa"), ("hespa", "@ hello"));
    assert_eq!(parse_bot_routing("@", "hespa"), ("hespa", "@"));
}

#[test]
fn chunk_splitting_respects_4000_char_limit_and_utf8_boundaries() {
    assert!(split_telegram_message("", TELEGRAM_CHUNK_LIMIT).is_empty());

    let short = "Hello Telegram 👋";
    assert_eq!(
        split_telegram_message(short, TELEGRAM_CHUNK_LIMIT),
        vec![short.to_owned()]
    );

    // Multi-byte UTF-8 emojis (4 bytes each, 1 char each): 9,500 chars -> 3 chunks.
    let emoji_wall: String = std::iter::repeat_n('🦀', 9_500).collect();
    let chunks = split_telegram_message(&emoji_wall, TELEGRAM_CHUNK_LIMIT);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0].chars().count(), 4_000);
    assert_eq!(chunks[1].chars().count(), 4_000);
    assert_eq!(chunks[2].chars().count(), 1_500);
    assert_eq!(chunks.concat(), emoji_wall);

    // Prefers newline boundary in the second half of the chunk without losing content.
    let line = "äöüß-line-content\n";
    let repeated = line.repeat(300); // 18 chars * 300 = 5,400 chars
    let nl_chunks = split_telegram_message(&repeated, TELEGRAM_CHUNK_LIMIT);
    assert_eq!(nl_chunks.len(), 2);
    assert!(nl_chunks[0].ends_with('\n'));
    assert!(nl_chunks[0].chars().count() <= TELEGRAM_CHUNK_LIMIT);
    assert!(nl_chunks[1].chars().count() <= TELEGRAM_CHUNK_LIMIT);
    assert_eq!(nl_chunks.concat(), repeated);
}

#[test]
fn perm_callback_encode_decode_roundtrip_and_validation() {
    let sid = Uuid::new_v4();

    for action in [PermAction::Once, PermAction::Always, PermAction::Deny] {
        let encoded = encode_perm_callback(action, sid, "req-42:sub");
        assert!(encoded.starts_with(&format!("perm:{}:", action.as_str())));
        assert!(encoded.len() <= TELEGRAM_CALLBACK_MAX_BYTES);

        let decoded = decode_perm_callback(&encoded);
        assert_eq!(
            decoded,
            Some(PermCallback {
                action,
                session_id: sid,
                request_id: "req-42:sub".to_owned(),
            })
        );
    }

    // Also decodes hyphenated UUID strings cleanly.
    let hyphenated = format!("perm:once:{sid}:req-99");
    assert_eq!(
        decode_perm_callback(&hyphenated),
        Some(PermCallback {
            action: PermAction::Once,
            session_id: sid,
            request_id: "req-99".to_owned(),
        })
    );

    // Invalid payloads are rejected.
    assert_eq!(decode_perm_callback(""), None);
    assert_eq!(decode_perm_callback("other:once:123:req"), None);
    assert_eq!(decode_perm_callback(&format!("perm:maybe:{sid}:req")), None);
    assert_eq!(decode_perm_callback("perm:once:not-a-uuid:req"), None);
    assert_eq!(decode_perm_callback(&format!("perm:deny:{sid}:")), None);
}

#[test]
fn authorization_filter_strictly_enforces_allowlist() {
    // Empty allowlist denies everyone (pairing safety default).
    assert!(!is_chat_authorized(&[], 123_456));
    assert!(!is_chat_authorized(&[], 0));

    let allowlist = vec![111_222, -100_999_888];
    assert!(is_chat_authorized(&allowlist, 111_222));
    assert!(is_chat_authorized(&allowlist, -100_999_888));
    assert!(!is_chat_authorized(&allowlist, 333_444));
    assert!(!is_chat_authorized(&allowlist, -111_222));
}

#[test]
fn commands_for_other_bots_are_recognised() {
    let own = Some("hespa_bot");
    assert!(command_for_other_bot("/status@other_bot", own));
    assert!(command_for_other_bot("  /help@Other_Bot please", own));
    assert!(!command_for_other_bot("/status@Hespa_Bot", own));
    assert!(!command_for_other_bot("/status", own));
    assert!(!command_for_other_bot("mail me at a@b.c", own));
    assert!(!command_for_other_bot("/status hi@other", own));
    // Without its own username the bridge cannot tell, so nothing is dropped.
    assert!(!command_for_other_bot("/status@other_bot", None));
}

#[test]
fn command_parser_handles_builtin_commands_and_passthrough() {
    assert_eq!(parse_command("/bots"), Some(TelegramCommand::Bots));
    assert_eq!(
        parse_command("/bots@hespa_bot"),
        Some(TelegramCommand::Bots)
    );
    assert_eq!(
        parse_command("/threads"),
        Some(TelegramCommand::Threads { bot_name: None })
    );
    assert_eq!(
        parse_command("/threads @coder"),
        Some(TelegramCommand::Threads {
            bot_name: Some("coder".to_owned())
        })
    );
    assert_eq!(
        parse_command("/thread Fix auth race"),
        Some(TelegramCommand::Thread {
            title: "Fix auth race".to_owned()
        })
    );
    assert_eq!(parse_command("/status"), Some(TelegramCommand::Status));
    assert_eq!(parse_command("/main"), Some(TelegramCommand::Main));
    assert_eq!(parse_command("/help"), Some(TelegramCommand::Help));
    assert_eq!(
        parse_command("/model opus"),
        Some(TelegramCommand::Model {
            arg: "opus".to_owned()
        })
    );
    assert_eq!(
        parse_command("/model@hespa_bot default"),
        Some(TelegramCommand::Model {
            arg: "default".to_owned()
        })
    );
    assert_eq!(
        parse_command("/effort high"),
        Some(TelegramCommand::Effort {
            arg: "high".to_owned()
        })
    );
    assert_eq!(
        parse_command("/mode acceptEdits"),
        Some(TelegramCommand::Mode {
            arg: "acceptEdits".to_owned()
        })
    );
    assert_eq!(
        parse_command("/memory rust deploy"),
        Some(TelegramCommand::Memory {
            query: "rust deploy".to_owned()
        })
    );
    assert_eq!(
        parse_command("/goal Ship auth verify: cargo test"),
        Some(TelegramCommand::Goal {
            arg: "Ship auth verify: cargo test".to_owned()
        })
    );
    assert_eq!(
        parse_command("/loop@hespa_bot 5m check CI --times 4"),
        Some(TelegramCommand::Loop {
            arg: "5m check CI --times 4".to_owned()
        })
    );
    assert_eq!(
        parse_command("/btw what changed?"),
        Some(TelegramCommand::Btw {
            question: "what changed?".to_owned()
        })
    );
    assert_eq!(
        parse_command("/bg run lint"),
        Some(TelegramCommand::Bg {
            prompt: "run lint".to_owned()
        })
    );
    assert_eq!(
        parse_command("/kanban create Fix bug"),
        Some(TelegramCommand::Kanban {
            arg: "create Fix bug".to_owned()
        })
    );
    assert_eq!(
        parse_command("/save html"),
        Some(TelegramCommand::Save {
            arg: "html".to_owned()
        })
    );
    // Unrecognized slash commands pass through to the bot engine.
    assert_eq!(parse_command("/compact"), None);
    assert_eq!(parse_command("hello world"), None);
}

#[test]
fn bridge_requires_non_empty_env_token() {
    let cfg = TelegramConfig {
        bot_token_env: "HESPA_TEST_NONEXISTENT_TG_TOKEN_XYZ".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "hespa".to_owned(),
        whisper_cmd: None,
        push_postfach: true,
    };
    let err = TelegramBridge::new(
        "ws://127.0.0.1:7420/ws".to_owned(),
        cfg,
        PathBuf::from("/tmp/hespa-test-media"),
    );
    assert!(matches!(
        err,
        Err(ChannelError::MissingBotToken { env_var })
            if env_var == "HESPA_TEST_NONEXISTENT_TG_TOKEN_XYZ"
    ));
}

#[test]
fn debug_output_redacts_bot_token() {
    let Ok(api) = TelegramApi::new("123456:SUPER_SECRET_BOT_TOKEN".to_owned()) else {
        panic!("failed to construct TelegramApi in test");
    };
    let rendered = format!("{api:?}");
    assert!(!rendered.contains("SUPER_SECRET_BOT_TOKEN"));
    assert!(rendered.contains("REDACTED"));
}

#[test]
fn long_permission_request_id_uses_64_byte_safe_alias() {
    let Ok(api) = TelegramApi::new("123456:TEST_TOKEN".to_owned()) else {
        panic!("failed to construct TelegramApi in test");
    };
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(4);
    let (tg_out_tx, _tg_out_rx) = mpsc::channel(4);
    let (internal_tx, _internal_rx) = mpsc::channel(4);
    let cfg = TelegramConfig {
        bot_token_env: "TG_TOKEN".to_owned(),
        allowed_chat_ids: vec![1],
        allowed_user_ids: Vec::new(),
        default_bot: "hespa".to_owned(),
        whisper_cmd: None,
        push_postfach: true,
    };
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-test-media"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );

    let sid = Uuid::new_v4();
    let long_req_id = format!("toolu_{}", Uuid::new_v4());
    let keyboard = state.build_permission_keyboard(sid, &long_req_id, Some("Always allow Bash"));
    let buttons: Vec<&InlineKeyboardButton> = keyboard.inline_keyboard.iter().flatten().collect();
    assert_eq!(buttons.len(), 3);
    for btn in buttons {
        assert!(btn.callback_data.len() <= TELEGRAM_CALLBACK_MAX_BYTES);
        let resolved = state.resolve_perm_callback(&btn.callback_data);
        assert!(resolved.is_some());
        if let Some(cb) = resolved {
            assert_eq!(cb.session_id, sid);
            assert_eq!(cb.request_id, long_req_id);
        }
    }
}

#[tokio::test]
async fn platform_status_tracks_daemon_connection_and_authorized_inbound() {
    let api = TelegramApi::new("123456:SUPER_SECRET_TEST_TOKEN".to_owned())
        .expect("TelegramApi should construct");
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, _tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(4);
    let cfg = TelegramConfig {
        bot_token_env: "TG_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let status = PlatformStatus::new(ChannelKind::Telegram);
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-test-media"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    )
    .with_platform_status(status.clone());
    let report = |frame: Option<ClientFrame>| match frame {
        Some(ClientFrame::ReportChannelStatus { report }) => report,
        other => panic!("expected a status report, got {other:?}"),
    };
    assert!(status.take_report().is_none(), "no daemon connection yet");

    state.handle_ws_event(WsBridgeEvent::Connected).await;
    status.degraded("getUpdates failed: 502");
    let first = report(status.take_report());
    assert_eq!(first.channel, ChannelKind::Telegram);
    assert_eq!(first.state, hespa_proto::ChannelState::Degraded);
    assert!(first.last_inbound_at.is_none());

    let text = |chat_id: i64| TgMessage {
        message_id: None,
        chat: TgChat {
            id: chat_id,
            chat_type: Some("private".to_owned()),
            username: None,
            first_name: None,
        },
        from: None,
        text: Some("/help".to_owned()),
        caption: None,
        photo: None,
        voice: None,
        document: None,
        audio: None,
        video: None,
        media_group_id: None,
        reply_to_message: None,
        location: None,
        venue: None,
    };
    // Messages from chats outside the allowlist do not count as inbound activity.
    state.handle_message(text(7)).await;
    assert!(status.take_report().is_none());
    state.handle_message(text(42)).await;
    status.connected();
    let after = report(status.take_report());
    assert_eq!(after.state, hespa_proto::ChannelState::Connected);
    assert!(after.last_inbound_at.is_some());

    // Daemon reconnect: the status is sent again in full.
    state.handle_ws_event(WsBridgeEvent::Disconnected).await;
    assert!(status.take_report().is_none());
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    assert!(status.take_report().is_some());
}

#[tokio::test]
async fn new_mobile_commands_emit_update_bot_recall_memory_and_enforce_allowlist() {
    use hespa_proto::{PermissionMode, ReasoningEffort, RecalledFact};

    let api = TelegramApi::new("123456:SUPER_SECRET_TEST_TOKEN".to_owned())
        .expect("TelegramApi should construct");
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(4);
    let cfg = TelegramConfig {
        bot_token_env: "TG_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-test-media"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    // The bridge asks for the chats stored with sessions (daemon restarts).
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::ListChannelChats { .. })
    ));

    let bot_id = Uuid::new_v4();
    let main_session_id = Uuid::new_v4();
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
    .expect("Bot JSON should deserialize");
    let main_session: Session = serde_json::from_value(json!({
        "id": main_session_id,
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
    .expect("Session JSON should deserialize");
    state
        .handle_server_frame(ServerFrame::BotCreated {
            bot: bot.clone(),
            main_session,
        })
        .await;
    state.bots_loaded = true;

    let send_text = |chat_id: i64, text: &str| TgMessage {
        message_id: None,
        chat: TgChat {
            id: chat_id,
            chat_type: Some(if chat_id < 0 { "group" } else { "private" }.to_owned()),
            username: None,
            first_name: None,
        },
        from: None,
        text: Some(text.to_owned()),
        caption: None,
        photo: None,
        voice: None,
        document: None,
        audio: None,
        video: None,
        media_group_id: None,
        reply_to_message: None,
        location: None,
        venue: None,
    };

    // Unauthorized group chat is silently blocked on all new commands.
    state.handle_message(send_text(-999, "/model opus")).await;
    state.handle_message(send_text(-999, "/effort max")).await;
    state.handle_message(send_text(-999, "/mode bypass")).await;
    state
        .handle_message(send_text(-999, "/memory secrets"))
        .await;
    assert!(ws_out_rx.try_recv().is_err());
    assert!(tg_out_rx.try_recv().is_err());

    // `/model opus` -> UpdateBot { model: Some(Some("opus")) } + confirmation on BotUpdated.
    state.handle_message(send_text(42, "/model opus")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, spec })
            if bid == bot_id && spec.model == Some(Some("opus".to_owned()))
    ));
    let mut updated_bot = bot.clone();
    updated_bot.model = Some("opus".to_owned());
    state
        .handle_server_frame(ServerFrame::BotUpdated {
            bot: updated_bot.clone(),
            persona_sync: None,
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("@coder") && text.contains("opus")
    ));

    // `/model default` -> UpdateBot { model: Some(None) }.
    state.handle_message(send_text(42, "/model default")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, spec })
            if bid == bot_id && spec.model == Some(None)
    ));

    // `/effort xhigh` -> UpdateBot { effort: Some(ReasoningEffort::XHigh) }.
    state.handle_message(send_text(42, "/effort xhigh")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, spec })
            if bid == bot_id && spec.effort == Some(ReasoningEffort::XHigh)
    ));

    // `/mode acceptEdits` -> UpdateBot { permissions: Some(PermissionMode::AcceptEdits) }.
    state
        .handle_message(send_text(42, "/mode acceptEdits"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, spec })
            if bid == bot_id && spec.permissions == Some(PermissionMode::AcceptEdits)
    ));

    // Invalid `/effort` or `/mode` replies with usage without sending a WS frame.
    state.handle_message(send_text(42, "/effort invalid")).await;
    assert!(ws_out_rx.try_recv().is_err());
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. }) if text.contains("Usage: /effort")
    ));

    // `/memory rust` -> RecallMemory + clean reply on MemoryRecalled.
    state.handle_message(send_text(42, "/memory rust")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RecallMemory { query, bot_id: None, as_of: None, .. })
            if query == "rust"
    ));
    let hit: RecalledFact = serde_json::from_value(json!({
        "fact": {
            "id": Uuid::new_v4(),
            "bot_id": null,
            "subject": "user",
            "predicate": "likes",
            "object": "Rust",
            "valid_from": "2026-12-06T00:00:00Z",
            "valid_until": null,
            "observed_at": "2026-12-06T00:00:00Z",
            "source_session_id": null,
            "source_seq": null,
            "epistemic": "confirmed",
            "base_salience": 1.0,
            "access_count": 1,
            "superseded_by": null,
            "invalidation_reason": null
        },
        "score": 0.9,
        "activation": 1.0,
        "hop_distance": 0
    }))
    .expect("RecalledFact JSON should deserialize");
    state
        .handle_server_frame(ServerFrame::MemoryRecalled {
            query: "rust".to_owned(),
            hits: vec![hit],
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("user likes Rust") && text.contains("confirmed")
    ));

    // `/help` stays concise and lists all new commands.
    state.handle_message(send_text(42, "/help")).await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("/model")
                && text.contains("/effort")
                && text.contains("/mode")
                && text.contains("/memory")
                && text.contains("/goal")
                && text.contains("/loop")
                && text.contains("/btw")
                && text.contains("/bg")
                && text.contains("/kanban")
                && text.contains("/save")
                && !text.contains("Alt+")
    ));
}

#[tokio::test]
async fn v5_power_commands_deliverables_and_save_upload_work_end_to_end() {
    use hespa_proto::{
        ExportFormat, GoalActionKind, GoalStatus, HandoffTarget, KanbanTask, LoopActionKind,
        SessionGoal, SessionLoop,
    };

    let api =
        TelegramApi::new("123456:V5_TEST_TOKEN".to_owned()).expect("TelegramApi should construct");
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(32);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(32);
    let (internal_tx, _internal_rx) = mpsc::channel(4);
    let cfg = TelegramConfig {
        bot_token_env: "TG_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-test-media"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    // The bridge asks for the chats stored with sessions (daemon restarts).
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::ListChannelChats { .. })
    ));

    let bot_id = Uuid::new_v4();
    let main_session_id = Uuid::new_v4();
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
    .expect("Bot JSON should deserialize");
    let main_session: Session = serde_json::from_value(json!({
        "id": main_session_id,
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
    .expect("Session JSON should deserialize");
    state
        .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
        .await;
    state.bots_loaded = true;

    let send_text = |text: &str| TgMessage {
        message_id: None,
        chat: TgChat {
            id: 42,
            chat_type: Some("private".to_owned()),
            username: None,
            first_name: None,
        },
        from: None,
        text: Some(text.to_owned()),
        caption: None,
        photo: None,
        voice: None,
        document: None,
        audio: None,
        video: None,
        media_group_id: None,
        reply_to_message: None,
        location: None,
        venue: None,
    };

    // 1. `/goal` with inline clauses -> Subscribe + SetGoal, reply on GoalUpdated.
    state
        .handle_message(send_text(
            "/goal Ship v0.4 verify: cargo test stop when: all pass",
        ))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == main_session_id
    ));
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SetGoal { session_id, objective, contract, .. })
            if session_id == main_session_id
                && objective == "Ship v0.4"
                && contract.verification.as_deref() == Some("cargo test")
                && contract.stop_when.as_deref() == Some("all pass")
    ));
    let goal: SessionGoal = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "session_id": main_session_id,
        "objective": "Ship v0.4",
        "contract": { "verification": "cargo test", "stop_when": "all pass" },
        "subgoals": [],
        "quality_gates": ["cargo test"],
        "max_turns": 20,
        "turns_used": 1,
        "status": "active",
        "last_gate_summary": null,
        "created_at": "2026-12-06T00:00:00Z",
        "updated_at": "2026-12-06T00:00:00Z"
    }))
    .expect("SessionGoal should deserialize");
    state
        .handle_server_frame(ServerFrame::GoalUpdated {
            session_id: main_session_id,
            goal: Some(goal),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("Goal [active]") && text.contains("Ship v0.4")
    ));

    // 2. `/goal gate add cargo clippy` -> GoalAction::AddGate.
    state
        .handle_message(send_text("/goal gate add cargo clippy"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::GoalAction { session_id, action: GoalActionKind::AddGate { command } })
            if session_id == main_session_id && command == "cargo clippy"
    ));

    // 3. `/loop 5m Check CI --times 3` -> SetLoop, reply on LoopUpdated.
    state
        .handle_message(send_text("/loop 5m Check CI --times 3"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SetLoop { session_id, prompt, interval_secs: Some(300), max_ticks: 3 })
            if session_id == main_session_id && prompt == "Check CI"
    ));
    let lp: SessionLoop = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "session_id": main_session_id,
        "prompt": "Check CI",
        "interval_secs": 300,
        "current_delay_secs": 300,
        "max_ticks": 3,
        "ticks_fired": 0,
        "next_run_at": "2026-12-06T00:05:00Z",
        "status": "active",
        "last_reply_hash": null,
        "created_at": "2026-12-06T00:00:00Z",
        "updated_at": "2026-12-06T00:00:00Z"
    }))
    .expect("SessionLoop should deserialize");
    state
        .handle_server_frame(ServerFrame::LoopUpdated {
            session_id: main_session_id,
            session_loop: Some(lp),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("Loop [active]") && text.contains("every 5m")
    ));

    // 4. `/loop stop` -> LoopAction::Stop.
    state.handle_message(send_text("/loop stop")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::LoopAction { session_id, action: LoopActionKind::Stop })
            if session_id == main_session_id
    ));

    // 5. `/btw What port?` -> AskBtw + BtwReply.
    state.handle_message(send_text("/btw What port?")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::AskBtw { session_id, question })
            if session_id == main_session_id && question == "What port?"
    ));
    state
        .handle_server_frame(ServerFrame::BtwReply {
            session_id: main_session_id,
            question: "What port?".to_owned(),
            answer: "Port 7420.".to_owned(),
            error: None,
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("BTW: What port?") && text.contains("Port 7420.")
    ));

    // 6. `/bg Run full audit` -> RunBackground + BackgroundStarted confirmation.
    state.handle_message(send_text("/bg Run full audit")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RunBackground { bot_id: bid, prompt, .. })
            if bid == bot_id && prompt == "Run full audit"
    ));
    let bg_session: Session = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "bot_id": bot_id,
        "kind": "thread",
        "engine_session_id": Uuid::new_v4(),
        "title": "Run full audit",
        "status": "running",
        "parent_id": null,
        "worktree_path": null,
        "unread_count": 0,
        "last_seq": 0,
        "created_at": "2026-12-06T00:00:00Z",
        "updated_at": "2026-12-06T00:00:00Z"
    }))
    .expect("bg Session should deserialize");
    let bg_id = bg_session.id;
    state
        .handle_server_frame(ServerFrame::BackgroundStarted {
            session: bg_session,
        })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == bg_id
    ));
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("Started background thread")
    ));

    // 7. `/kanban create @coder Fix leak` + `/kanban list` + `/kanban dispatch`.
    state
        .handle_message(send_text("/kanban create @coder Fix leak"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::CreateKanbanTask { title, assignee_bot_id, .. })
            if title == "Fix leak" && assignee_bot_id == Some(bot_id)
    ));
    let task: KanbanTask = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "board": "default",
        "title": "Fix leak",
        "body": "",
        "status": "todo",
        "assignee_bot_id": bot_id,
        "workspace_mode": { "kind": "bot_cwd" },
        "worktree_path": null,
        "session_id": null,
        "goal_mode": false,
        "quality_gate_cmd": null,
        "parent_ids": [],
        "artifacts": [],
        "retries": 0,
        "max_retries": 2,
        "last_error": null,
        "created_at": "2026-12-06T00:00:00Z",
        "updated_at": "2026-12-06T00:00:00Z"
    }))
    .expect("KanbanTask should deserialize");
    state
        .handle_server_frame(ServerFrame::KanbanTaskUpdated { task: task.clone() })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("Fix leak") && text.contains("[todo]")
    ));

    state.handle_message(send_text("/kanban list")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::ListKanban { board: None })
    ));
    state
        .handle_server_frame(ServerFrame::KanbanBoard {
            board: "default".to_owned(),
            tasks: vec![task],
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("Kanban default") && text.contains("Fix leak")
    ));

    state.handle_message(send_text("/kanban dispatch")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::DispatchKanban { board: None })
    ));

    // 8. `/save json` -> ExportSession { redact_secrets: true } + SendFile upload.
    state.handle_message(send_text("/save json")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::ExportSession {
            session_id,
            format: ExportFormat::Json,
            redact_secrets: true,
        }) if session_id == main_session_id
    ));
    state
        .handle_server_frame(ServerFrame::SessionExported {
            session_id: main_session_id,
            format: ExportFormat::Json,
            filename: "session.json".to_owned(),
            content: r#"{"ok":true}"#.to_owned(),
            redacted_count: 2,
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendFile {
            chat_id: 42,
            filename,
            mime_type,
            bytes,
            caption: Some(cap),
            is_photo: false,
        }) if filename == "session.json"
            && mime_type.starts_with("application/json")
            && bytes == br#"{"ok":true}"#
            && cap.contains("2 secrets redacted")
    ));

    // 9. Session events: Deliverables, GoalStatusChanged, LoopTick, HandoffResult.
    let deliv_ev: SessionEvent = serde_json::from_value(json!({
        "seq": 10,
        "session_id": main_session_id,
        "ts": "2026-12-06T00:01:00Z",
        "payload": {
            "kind": "deliverables",
            "files": [{
                "id": "d1",
                "path": "/tmp/chart.png",
                "filename": "chart.png",
                "kind": "image",
                "mime_type": "image/png",
                "size_bytes": 4096
            }]
        }
    }))
    .expect("Deliverables event should deserialize");
    state
        .handle_server_frame(ServerFrame::Event { event: deliv_ev })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendDeliverables { chat_id: 42, files, .. })
            if files.len() == 1 && files[0].kind == DeliverableKind::Image
    ));

    // Main-thread tool-result images go out like image deliverables.
    let image_ev: SessionEvent = serde_json::from_value(json!({
        "seq": 10,
        "session_id": main_session_id,
        "ts": "2026-12-06T00:01:01Z",
        "payload": {
            "kind": "tool_image",
            "tool_use_id": "toolu_shot",
            "media_type": "image/png",
            "width": 4,
            "height": 3,
            "size_bytes": 73,
            "file": {
                "id": "img1",
                "path": "/tmp/tool-images/img1.png",
                "filename": "image-img1.png",
                "kind": "image",
                "mime_type": "image/png",
                "size_bytes": 73
            }
        }
    }))
    .expect("ToolImage event should deserialize");
    state
        .handle_server_frame(ServerFrame::Event { event: image_ev })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendDeliverables { chat_id: 42, files, .. })
            if files.len() == 1 && files[0].id == "img1"
    ));

    let goal_ev: SessionEvent = serde_json::from_value(json!({
        "seq": 11,
        "session_id": main_session_id,
        "ts": "2026-12-06T00:01:05Z",
        "payload": {
            "kind": "goal_status_changed",
            "status": "achieved",
            "turns_used": 3,
            "max_turns": 20,
            "detail": "All gates green"
        }
    }))
    .expect("GoalStatusChanged event should deserialize");
    state
        .handle_server_frame(ServerFrame::Event { event: goal_ev })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains(GoalStatus::Achieved.as_str()) && text.contains("All gates green")
    ));

    let loop_ev: SessionEvent = serde_json::from_value(json!({
        "seq": 12,
        "session_id": main_session_id,
        "ts": "2026-12-06T00:01:10Z",
        "payload": {
            "kind": "loop_tick",
            "tick": 2,
            "max_ticks": 5,
            "detail": "CI green"
        }
    }))
    .expect("LoopTick event should deserialize");
    state
        .handle_server_frame(ServerFrame::Event { event: loop_ev })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("Loop tick #2/5") && text.contains("CI green")
    ));

    state
        .handle_server_frame(ServerFrame::HandoffResult {
            session_id: main_session_id,
            target: HandoffTarget::Telegram,
            ok: true,
            detail: "delivered".to_owned(),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("Handoff to telegram succeeded")
    ));
}

#[tokio::test]
async fn inbound_document_audio_video_deserialization_size_guard_and_dispatch() {
    // 1. Deserialize Telegram document, audio, and video updates cleanly.
    let doc_msg: TgMessage = serde_json::from_value(json!({
        "chat": { "id": 42 },
        "caption": "@coder review this spec",
        "document": {
            "file_id": "doc_123",
            "file_name": "architecture.pdf",
            "mime_type": "application/pdf",
            "file_size": 12345
        }
    }))
    .expect("TgMessage document should deserialize");
    assert_eq!(
        doc_msg
            .document
            .as_ref()
            .and_then(|d| d.file_name.as_deref()),
        Some("architecture.pdf")
    );

    let audio_msg: TgMessage = serde_json::from_value(json!({
        "chat": { "id": 42 },
        "audio": {
            "file_id": "aud_1",
            "file_name": "memo.mp3",
            "mime_type": "audio/mpeg",
            "file_size": 2048
        }
    }))
    .expect("TgMessage audio should deserialize");
    assert!(audio_msg.audio.is_some());

    let video_msg: TgMessage = serde_json::from_value(json!({
        "chat": { "id": 42 },
        "video": {
            "file_id": "vid_1",
            "file_name": "repro.mp4",
            "mime_type": "video/mp4",
            "file_size": 4096
        }
    }))
    .expect("TgMessage video should deserialize");
    assert!(video_msg.video.is_some());

    // 2. Oversized (> 50 MiB) document is rejected before download with a clear notice.
    let api = TelegramApi::new("123456:MEDIA_TEST_TOKEN".to_owned())
        .expect("TelegramApi should construct");
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = TelegramConfig {
        bot_token_env: "TG_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-test-media"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    // The bridge asks for the chats stored with sessions (daemon restarts).
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::ListChannelChats { .. })
    ));

    let bot_id = Uuid::new_v4();
    let main_session_id = Uuid::new_v4();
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
    .expect("Bot JSON should deserialize");
    let main_session: Session = serde_json::from_value(json!({
        "id": main_session_id,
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
    .expect("Session JSON should deserialize");
    state
        .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
        .await;
    state.bots_loaded = true;

    let huge_doc: TgMessage = serde_json::from_value(json!({
        "chat": { "id": 42 },
        "document": {
            "file_id": "huge_1",
            "file_name": "giant.zip",
            "mime_type": "application/zip",
            "file_size": 60_000_000u64
        }
    }))
    .expect("huge TgMessage should deserialize");
    state.handle_message(huge_doc).await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, text, .. })
            if text.contains("Skipping Telegram document attachment")
    ));

    // 3. Dispatched Attachment::File with empty caption emits ClientFrame::SendMessage cleanly.
    let pdf_att = Attachment::from_path("/tmp/tg-1/architecture.pdf", 12345);
    state
        .handle_internal_event(BridgeInternal::DispatchMessage {
            chat_id: 42,
            target_bot: "coder".to_owned(),
            text: String::new(),
            attachments: vec![pdf_att.clone()],
            album: None,
        })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == main_session_id
    ));
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SendMessage { session_id, text, attachments, .. })
            if session_id == main_session_id && text.is_empty() && attachments == vec![pdf_att]
    ));

    // 4. The items of an album (one caption) make one message once the album is quiet.
    let photos: Vec<Attachment> = (0..3)
        .map(|i| Attachment::from_path(format!("/tmp/tg-1/photo-{i}.jpg"), 100))
        .collect();
    let start = Instant::now();
    for (i, photo) in photos.iter().enumerate() {
        state
            .handle_internal_event(BridgeInternal::DispatchMessage {
                chat_id: 42,
                target_bot: "coder".to_owned(),
                text: if i == 1 {
                    "compare these".to_owned()
                } else {
                    String::new()
                },
                attachments: vec![photo.clone()],
                album: Some("album-1".to_owned()),
            })
            .await;
    }
    assert!(
        ws_out_rx.try_recv().is_err(),
        "nothing goes out while the album is open"
    );
    let deadline = state.next_album_deadline().unwrap();
    assert!(deadline >= start + ALBUM_QUIET);
    state.flush_debounced(deadline).await;
    let Some(ClientFrame::SendMessage {
        text, attachments, ..
    }) = ws_out_rx.try_recv().ok()
    else {
        panic!("expected one message for the album");
    };
    assert_eq!(text, "compare these");
    assert_eq!(attachments, photos);
    assert!(ws_out_rx.try_recv().is_err());
    assert!(state.next_album_deadline().is_none());
}

#[tokio::test]
async fn telegram_api_retries_http_429_with_retry_after() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock telegram server");
    let addr = listener.local_addr().expect("local addr");

    let server = tokio::spawn(async move {
        for attempt in 0..3usize {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let (status_line, body) = if attempt < 2 {
                (
                    "HTTP/1.1 429 Too Many Requests",
                    r#"{"ok":false,"error_code":429,"description":"Too Many Requests","parameters":{"retry_after":0.05}}"#,
                )
            } else {
                (
                    "HTTP/1.1 200 OK",
                    r#"{"ok":true,"result":{"message_id":9}}"#,
                )
            };
            let resp = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        }
    });

    let api = TelegramApi::with_base_url("test-token".to_owned(), format!("http://{addr}"))
        .expect("telegram api");
    let msg_id = api
        .send_message(42, "hello after 429", None)
        .await
        .expect("send_message should succeed after 429 retries");
    assert_eq!(msg_id, Some(9));
    server.await.expect("server task");
}

#[test]
fn reply_context_and_location_become_text() {
    let msg: TgMessage = serde_json::from_value(json!({
        "message_id": 5,
        "chat": { "id": 42, "type": "private" },
        "text": "do the second one",
        "reply_to_message": {
            "message_id": 3,
            "text": "Options:\n1. rebase\n2. merge"
        }
    }))
    .expect("reply message");
    assert_eq!(
        with_reply_context(
            msg.text.as_deref().unwrap_or_default(),
            msg.reply_to_message.as_ref()
        ),
        "In reply to:\n> Options:\n> 1. rebase\n> 2. merge\n\ndo the second one"
    );
    assert_eq!(with_reply_context("hi", None), "hi");

    let venue: TgMessage = serde_json::from_value(json!({
        "chat": { "id": 42 },
        "location": { "latitude": 52.52, "longitude": 13.405 },
        "venue": {
            "location": { "latitude": 52.52, "longitude": 13.405 },
            "title": "Office",
            "address": "Main St 1"
        }
    }))
    .expect("venue message");
    let text = location_text(venue.location.as_ref(), venue.venue.as_ref()).expect("text");
    assert!(
        text.starts_with("Shared location: Office, Main St 1 (52.520000, 13.405000)"),
        "{text}"
    );
    assert!(text.contains("openstreetmap.org/?mlat=52.520000&mlon=13.405000"));
    assert!(location_text(None, None).is_none());
}

#[tokio::test]
async fn telegram_sends_markdown_as_html_and_falls_back_to_plain_text() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for attempt in 0..2usize {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 16384];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = raw.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned();
            bodies.push(serde_json::from_str::<Value>(&body).expect("json body"));
            let (status_line, reply) = if attempt == 0 {
                (
                    "HTTP/1.1 400 Bad Request",
                    r#"{"ok":false,"error_code":400,"description":"Bad Request: can't parse entities: Unsupported start tag"}"#,
                )
            } else {
                (
                    "HTTP/1.1 200 OK",
                    r#"{"ok":true,"result":{"message_id":7}}"#,
                )
            };
            let resp = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        }
        bodies
    });

    let api = TelegramApi::with_base_url("test-token".to_owned(), format!("http://{addr}"))
        .expect("telegram api");
    let md = "**Done.** Run:\n```sh\ncargo test\n```";
    let msg_id = api.send_message(42, md, None).await.expect("send");
    assert_eq!(msg_id, Some(7));
    let bodies = server.await.expect("server task");
    assert_eq!(bodies[0]["parse_mode"], "HTML");
    assert_eq!(
        bodies[0]["text"],
        "<b>Done.</b> Run:\n<pre><code class=\"language-sh\">cargo test</code></pre>"
    );
    assert!(bodies[1].get("parse_mode").is_none());
    assert_eq!(bodies[1]["text"], md);
}

#[cfg(unix)]
#[tokio::test]
async fn telegram_voice_command_and_spoken_reply_after_turn() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().expect("tempdir");
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    // Fake `say` writes the spoken text; no ffmpeg on the search path -> raw AIFF.
    let say = bin.join("say");
    std::fs::write(
            &say,
            "#!/bin/sh\nout=''; in=''\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) out=\"$2\";; -f) in=\"$2\";; esac; shift; done\ncat \"$in\" > \"$out\"\n",
        )
        .expect("say");
    std::fs::set_permissions(&say, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    hespa_voice::install_speaker(
        hespa_voice::Speaker::new(hespa_proto::SpeakConfig {
            backend: hespa_proto::SpeakBackend::Say,
            ..hespa_proto::SpeakConfig::default()
        })
        .with_search_path(bin.as_os_str()),
    );

    let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = TelegramConfig {
        bot_token_env: "TELEGRAM_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let api = TelegramApi::new("tok".to_owned()).expect("api");
    let mut state = BridgeState::new(
        cfg,
        tmp.path().join("media"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    assert_eq!(
        parse_command("/voice on"),
        Some(TelegramCommand::Voice {
            arg: "on".to_owned()
        })
    );
    state
        .handle_command(
            42,
            TelegramCommand::Voice {
                arg: "on".to_owned(),
            },
        )
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { ref text, .. }) if text.starts_with("Spoken replies are on")
    ));

    let sid = Uuid::new_v4();
    state.session_origin_chat.insert(sid, 42);
    let event = |seq: i64, payload: Value| -> SessionEvent {
        serde_json::from_value(json!({
            "seq": seq,
            "session_id": sid,
            "ts": "2026-12-06T00:00:02Z",
            "payload": payload
        }))
        .expect("event")
    };
    state
        .handle_session_event(event(
            1,
            json!({ "kind": "assistant_text", "text": "**Done.** All tests pass." }),
        ))
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { .. })
    ));
    state
        .handle_session_event(SessionEvent {
            seq: 2,
            session_id: sid,
            ts: chrono::Utc::now(),
            payload: EventPayload::TurnComplete {
                usage: hespa_proto::TurnUsage::default(),
                is_error: false,
                result_text: None,
            },
        })
        .await;
    let mut voice = None;
    for _ in 0..50 {
        match tokio::time::timeout(Duration::from_millis(100), tg_out_rx.recv()).await {
            Ok(Some(TgOutbound::SendVoice {
                bytes,
                is_opus,
                filename,
                ..
            })) => {
                voice = Some((bytes, is_opus, filename));
                break;
            }
            Ok(Some(_)) | Err(_) => {}
            Ok(None) => break,
        }
    }
    hespa_voice::install_speaker(hespa_voice::Speaker::default());
    let (bytes, is_opus, filename) = voice.expect("spoken reply");
    assert_eq!(String::from_utf8_lossy(&bytes), "Done. All tests pass.");
    assert!(!is_opus);
    assert_eq!(filename, "reply.aiff");
}

#[tokio::test]
async fn telegram_replay_stop_error_and_permission_markup_clear() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = TelegramConfig {
        bot_token_env: "TELEGRAM_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let api = TelegramApi::new("tok".to_owned()).expect("api");
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-tg-test"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    // The bridge asks for the chats stored with sessions (daemon restarts).
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::ListChannelChats { .. })
    ));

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
    .expect("Bot JSON");
    let main_session: Session = serde_json::from_value(json!({
        "id": sid,
        "bot_id": bot_id,
        "kind": "main",
        "engine_session_id": Uuid::new_v4(),
        "title": "Main",
        "status": "running",
        "parent_id": null,
        "worktree_path": null,
        "unread_count": 0,
        "last_seq": 5,
        "created_at": "2026-12-06T00:00:00Z",
        "updated_at": "2026-12-06T00:00:00Z"
    }))
    .expect("Session JSON");
    state
        .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
        .await;
    state.bots_loaded = true;
    state.session_origin_chat.insert(sid, 42);
    state.session_last_seq.insert(sid, 5);

    // Replay delivers missed seq > 5.
    let ev: SessionEvent = serde_json::from_value(json!({
        "seq": 6,
        "session_id": sid,
        "ts": "2026-12-06T00:00:02Z",
        "payload": { "kind": "assistant_text", "text": "completed while disconnected" }
    }))
    .expect("event");
    state
        .handle_server_frame(ServerFrame::Replay {
            session_id: sid,
            events: vec![ev],
            pending_permissions: Vec::new(),
            window: None,
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, ref text, .. })
            if text == "completed while disconnected"
    ));

    // Callback query responds to permission AND clears inline keyboard markup.
    let cb = TgCallbackQuery {
        id: "cb-1".to_owned(),
        from: TgUser { id: 42 },
        message: Some(TgMessage {
            message_id: Some(777),
            chat: TgChat {
                id: 42,
                chat_type: Some("private".to_owned()),
                username: None,
                first_name: None,
            },
            from: None,
            text: None,
            caption: None,
            photo: None,
            voice: None,
            document: None,
            audio: None,
            video: None,
            media_group_id: None,
            reply_to_message: None,
            location: None,
            venue: None,
        }),
        data: Some(encode_perm_callback(PermAction::Once, sid, "req-7")),
    };
    state.handle_callback_query(cb).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RespondPermission { session_id, ref request_id, behavior: PermissionBehavior::AllowOnce })
            if session_id == sid && request_id == "req-7"
    ));
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::AnswerCallback { ref callback_query_id, .. })
            if callback_query_id == "cb-1"
    ));
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::ClearReplyMarkup {
            chat_id: 42,
            message_id: 777
        })
    ));

    // `/stop` sends Interrupt.
    assert_eq!(
        parse_command("/stop"),
        Some(TelegramCommand::Stop { target_bot: None })
    );
    assert_eq!(
        parse_command("/cancel@hespa_bot @coder"),
        Some(TelegramCommand::Stop {
            target_bot: Some("coder".to_owned())
        })
    );
    state
        .handle_command(42, TelegramCommand::Stop { target_bot: None })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Interrupt { session_id }) if session_id == sid
    ));
    let _ = tg_out_rx.try_recv();

    // ServerFrame::Error surfaces back to chat 42.
    state
        .handle_server_frame(ServerFrame::Error {
            code: "internal".to_owned(),
            message: "Engine busy".to_owned(),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, ref text, .. })
            if text.contains("internal") && text.contains("Engine busy")
    ));
}

#[tokio::test]
async fn telegram_dm_pairing_stays_fail_closed_until_approved_and_adds_live_allowlist() {
    let cfg = TelegramConfig {
        bot_token_env: "HESPA_TEST_TOKEN".to_owned(),
        allowed_chat_ids: vec![],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let api = TelegramApi::new("test-token".to_owned()).expect("api");
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-test"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    state.connected = true;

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
    let main_session: Session = serde_json::from_value(json!({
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
    state
        .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
        .await;
    state.bots_loaded = true;

    let dm = TgMessage {
        message_id: Some(1),
        chat: TgChat {
            id: 777,
            chat_type: Some("private".to_owned()),
            username: Some("alice".to_owned()),
            first_name: Some("Alice".to_owned()),
        },
        from: None,
        text: Some("hello bot".to_owned()),
        caption: None,
        photo: None,
        voice: None,
        document: None,
        audio: None,
        video: None,
        media_group_id: None,
        reply_to_message: None,
        location: None,
        venue: None,
    };

    // Unauthorized DM emits CreatePairingCode and does NOT dispatch SendMessage.
    state.handle_message(dm.clone()).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Telegram,
            ref external_id,
            ref display_name,
        }) if external_id == "777" && display_name == "@alice"
    ));
    assert!(ws_out_rx.try_recv().is_err());

    // Daemon returns pending code -> bridge sends polite pairing instruction.
    let code_entry: hespa_proto::ChannelPairingCode = serde_json::from_value(json!({
        "code": "ABCD2345",
        "channel": "telegram",
        "external_id": "777",
        "display_name": "@alice",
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
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 777, ref text, .. })
            if text.contains("hespa pairing approve telegram ABCD2345")
    ));

    // Still fail-closed before approval.
    state.handle_message(dm.clone()).await;
    assert!(ws_out_rx.try_recv().is_err());

    // Approval adds chat 777 to live runtime allowlist immediately!
    state
        .handle_server_frame(ServerFrame::PairingResolved {
            code: "ABCD2345".to_owned(),
            approved: true,
            channel: ChannelKind::Telegram,
            external_id: "777".to_owned(),
            persisted: true,
            persist_error: None,
        })
        .await;
    assert!(state.config.allowed_chat_ids.contains(&777));
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 777, ref text, .. })
            if text.contains("Pairing approved")
    ));

    // Subsequent message now dispatches cleanly.
    state.handle_message(dm).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == sid
    ));
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SendMessage { session_id, ref text, .. })
            if session_id == sid && text == "hello bot"
    ));
}

#[tokio::test]
async fn group_chats_honor_allowed_user_ids_for_messages_and_permission_buttons() {
    let api = TelegramApi::new("123456:SUPER_SECRET_TEST_TOKEN".to_owned())
        .expect("TelegramApi should construct");
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, _tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(4);
    let cfg = TelegramConfig {
        bot_token_env: "TG_TOKEN".to_owned(),
        allowed_chat_ids: vec![-500, 42],
        allowed_user_ids: vec![7],
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-test-media"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    // The bridge asks for the chats stored with sessions (daemon restarts).
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::ListChannelChats { .. })
    ));
    let bot_id = Uuid::new_v4();
    let bot: Bot = serde_json::from_value(json!({
        "id": bot_id,
        "name": "coder",
        "engine": "claude_code",
        "model": null,
        "effort": "default",
        "auth_mode": { "kind": "subscription" },
        "workspace_path": "/tmp/hespa-test-ws",
        "persona": "",
        "permissions": "manual",
        "created_at": "2026-12-06T00:00:00Z"
    }))
    .expect("Bot JSON should deserialize");
    let main_session: Session = serde_json::from_value(json!({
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
    .expect("Session JSON should deserialize");
    state
        .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
        .await;
    state.bots_loaded = true;
    while ws_out_rx.try_recv().is_ok() {}

    let msg_from = |chat_id: i64, sender: Option<i64>, text: &str| TgMessage {
        message_id: Some(1),
        chat: TgChat {
            id: chat_id,
            chat_type: Some(if chat_id < 0 { "group" } else { "private" }.to_owned()),
            username: None,
            first_name: None,
        },
        from: sender.map(|id| TgUser { id }),
        text: Some(text.to_owned()),
        caption: None,
        photo: None,
        voice: None,
        document: None,
        audio: None,
        video: None,
        media_group_id: None,
        reply_to_message: None,
        location: None,
        venue: None,
    };

    // Group member not in allowed_user_ids, and an anonymous sender: blocked.
    state
        .handle_message(msg_from(-500, Some(8), "/model opus"))
        .await;
    state
        .handle_message(msg_from(-500, None, "/model opus"))
        .await;
    assert!(ws_out_rx.try_recv().is_err());

    // A non-allowed group member pressing a permission button is refused before any
    // RespondPermission frame is sent.
    state
        .handle_callback_query(TgCallbackQuery {
            id: "cb-1".to_owned(),
            from: TgUser { id: 8 },
            message: Some(msg_from(-500, Some(7), "Allow tool?")),
            data: Some("allow:anything".to_owned()),
        })
        .await;
    assert!(ws_out_rx.try_recv().is_err());

    // Allowed group member passes.
    state
        .handle_message(msg_from(-500, Some(7), "/model opus"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, .. }) if bid == bot_id
    ));

    // Private chats are authorized by the chat allowlist alone.
    state
        .handle_message(msg_from(42, Some(42), "/model sonnet"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, .. }) if bid == bot_id
    ));
}

#[tokio::test]
async fn telegram_sends_task_lines_but_never_subagent_steps() {
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = TelegramConfig {
        bot_token_env: "TELEGRAM_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let api = TelegramApi::new("tok".to_owned()).expect("api");
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-tg-test"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    let sid = Uuid::new_v4();
    state.session_origin_chat.insert(sid, 42);

    let events = crate::common::subagent_task_test_events(sid);
    assert_eq!(events.len(), 6);
    for event in events {
        state
            .handle_server_frame(ServerFrame::Event { event })
            .await;
    }
    let mut sent = Vec::new();
    while let Ok(out) = tg_out_rx.try_recv() {
        match out {
            TgOutbound::SendMessage {
                chat_id: 42, text, ..
            } => sent.push(text),
            other => panic!("unexpected outbound {other:?}"),
        }
    }
    // Telegram replies are plain text: no Markdown code spans.
    let expected: Vec<String> = crate::common::SUBAGENT_TASK_TEST_LINES
        .iter()
        .map(|l| l.replace('`', ""))
        .collect();
    assert_eq!(sent, expected);
}

/// Minimal scripted HTTP server: answers each connection with the next `(status, body)`
/// and records every JSON request body.
async fn scripted_http_server(
    script: Vec<(&'static str, &'static str)>,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock server");
    let addr = listener.local_addr().expect("local addr");
    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&bodies);
    let handle = tokio::spawn(async move {
        for (status_line, body) in script {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            let header_end = loop {
                let n = sock.read(&mut buf).await.expect("read");
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
                assert!(n > 0, "connection closed before headers");
            };
            let headers = String::from_utf8_lossy(&raw[..header_end]).to_ascii_lowercase();
            let content_len: usize = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            while raw.len() < header_end + content_len {
                let n = sock.read(&mut buf).await.expect("read body");
                assert!(n > 0, "connection closed before body");
                raw.extend_from_slice(&buf[..n]);
            }
            if let Ok(json) = serde_json::from_slice::<Value>(&raw[header_end..]) {
                seen.lock().expect("lock").push(json);
            }
            let resp = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        }
    });
    (format!("http://{addr}"), bodies, handle)
}

const TG_OK: (&str, &str) = (
    "HTTP/1.1 200 OK",
    r#"{"ok":true,"result":{"message_id":77}}"#,
);
const TG_FAIL: (&str, &str) = (
    "HTTP/1.1 500 Internal Server Error",
    r#"{"ok":false,"error_code":500,"description":"Internal Server Error"}"#,
);

#[tokio::test]
async fn telegram_outbound_retry_resumes_missing_chunks_after_restart() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (base, bodies, server) = scripted_http_server(vec![TG_OK, TG_FAIL, TG_OK, TG_OK]).await;
    let api = TelegramApi::with_base_url("tok".to_owned(), base).expect("api");
    let (internal_tx, _internal_rx) = mpsc::channel(8);

    let text = format!(
        "{}\n{}\n{}",
        "A".repeat(3_990),
        "B".repeat(3_990),
        "C".repeat(50)
    );
    assert_eq!(telegram_chunks(&text).len(), 3);

    let mut queue = OutboundQueue::open(tmp.path(), "telegram", telegram_chunks);
    send_or_enqueue_telegram(
        &api,
        &mut queue,
        &internal_tx,
        OutboundItem::message("42", None, text.clone()),
        None,
    )
    .await;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue.entries()[0].pending_chunks.len(), 2);
    assert!(queue.entries()[0].pending_chunks[0].starts_with('B'));
    drop(queue);

    // Restart: the reloaded queue retries only the two missing chunks.
    let mut reloaded = OutboundQueue::open(tmp.path(), "telegram", telegram_chunks);
    assert_eq!(reloaded.len(), 1);
    retry_due_telegram_entries(&api, &mut reloaded, &internal_tx, now_epoch_secs() + 60).await;
    assert!(reloaded.is_empty());
    server.await.expect("server");

    let texts: Vec<String> = bodies
        .lock()
        .expect("lock")
        .iter()
        .map(|b| b["text"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(texts.len(), 4);
    assert!(texts[0].starts_with('A'));
    assert!(texts[1].starts_with('B'));
    assert!(texts[2].starts_with('B'));
    assert!(texts[3].starts_with('C'));
    assert_eq!(texts.iter().filter(|t| t.starts_with('A')).count(), 1);
}

#[tokio::test]
async fn telegram_permission_prompt_is_retried_with_its_keyboard() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (base, bodies, server) = scripted_http_server(vec![TG_FAIL, TG_OK]).await;
    let api = TelegramApi::with_base_url("tok".to_owned(), base).expect("api");
    let (internal_tx, mut internal_rx) = mpsc::channel(8);
    let markup =
        json!({"inline_keyboard": [[{"text": "Allow Once", "callback_data": "perm:once"}]]});

    let mut queue = OutboundQueue::open(tmp.path(), "telegram", telegram_chunks);
    send_or_enqueue_telegram(
        &api,
        &mut queue,
        &internal_tx,
        OutboundItem::permission_prompt("42", None, "Allow Bash?", "req-9", markup.clone()),
        None,
    )
    .await;
    assert_eq!(queue.len(), 1);
    assert_eq!(
        queue.entries()[0].kind,
        crate::OutboundKind::PermissionPrompt
    );
    assert!(internal_rx.try_recv().is_err());

    retry_due_telegram_entries(&api, &mut queue, &internal_tx, now_epoch_secs() + 60).await;
    assert!(queue.is_empty());
    server.await.expect("server");
    assert!(matches!(
        internal_rx.try_recv().ok(),
        Some(BridgeInternal::PermissionMessageSent { ref request_id, chat_id: 42, message_id: 77, ref prompt_text })
            if request_id == "req-9" && prompt_text == "Allow Bash?"
    ));
    let sent = bodies.lock().expect("lock");
    assert_eq!(sent[1]["reply_markup"], markup);
    assert_eq!(sent[1]["text"], "Allow Bash?");
}

#[tokio::test]
async fn telegram_bridge_drops_resolved_prompts_and_surfaces_dead_letters() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = TelegramConfig {
        bot_token_env: "TELEGRAM_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: true,
    };
    let api = TelegramApi::new("tok".to_owned()).expect("api");
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-tg-test"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    let sid = Uuid::new_v4();
    state.session_origin_chat.insert(sid, 42);
    state.session_last_seq.insert(sid, 5);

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
    state
        .handle_server_frame(ServerFrame::Event { event: request })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, reply_markup: Some(_), perm_request_id: Some(ref id), .. })
            if id == "req-5"
    ));

    // Resolved elsewhere (TUI/Web) before the prompt was delivered: drop the queued retry.
    let decision: SessionEvent = serde_json::from_value(json!({
        "seq": 7,
        "session_id": sid,
        "ts": "2026-12-06T00:00:03Z",
        "payload": {
            "kind": "permission_decision",
            "request_id": "req-5",
            "behavior": {"kind": "allow_once"}
        }
    }))
    .expect("event");
    state
        .handle_server_frame(ServerFrame::Event { event: decision })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::DropPermissionPrompt { ref request_id }) if request_id == "req-5"
    ));

    // A prompt that was in flight and lands anyway gets its buttons cleared at once.
    state
        .handle_internal_event(BridgeInternal::PermissionMessageSent {
            request_id: "req-5".to_owned(),
            chat_id: 42,
            message_id: 900,
            prompt_text: "Permission requested: Bash".to_owned(),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::ClearReplyMarkup {
            chat_id: 42,
            message_id: 900
        })
    ));
    assert!(!state.perm_messages.contains_key("req-5"));

    // Dead letters are reported to the daemon Inbox; Inbox digests are not.
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut queue = OutboundQueue::with_path(tmp.path().join("q.jsonl"), 1, telegram_chunks);
    let msg = queue
        .enqueue(
            OutboundItem::message("42", None, "nightly report"),
            0,
            None,
            "HTTP 502",
        )
        .expect("queued");
    let digest = queue
        .enqueue(
            OutboundItem::inbox_digest("42", None, "digest"),
            0,
            None,
            "HTTP 502",
        )
        .expect("queued");
    for id in [digest, msg] {
        let RetryOutcome::DeadLettered(dead) = queue.mark_failed(id, 10, 0, None, "HTTP 502")
        else {
            panic!("expected dead letter");
        };
        state
            .handle_internal_event(BridgeInternal::DeadLetter(dead))
            .await;
    }
    match ws_out_rx.try_recv() {
        Ok(ClientFrame::ReportOutboundDeadLetter {
            channel,
            target,
            bot,
            preview,
            ..
        }) => {
            assert_eq!(channel, ChannelKind::Telegram);
            assert_eq!(target, "42");
            assert_eq!(bot.as_deref(), Some("coder"));
            assert_eq!(preview, "nightly report");
        }
        other => panic!("expected dead-letter report, got {other:?}"),
    }
    assert!(ws_out_rx.try_recv().is_err());

    // Inbox pushes use the dedicated digest outbound kind.
    let item: hespa_proto::PostfachItem = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "bot_id": Uuid::new_v4(),
        "session_id": null,
        "title": "Undelivered Telegram message",
        "summary": "nightly report",
        "read": false,
        "created_at": "2026-12-06T00:00:00Z"
    }))
    .expect("postfach item");
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item,
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::InboxDigest { chat_id: 42, ref text }) if text.contains("nightly report")
    ));
}

fn tg_prompt_state() -> (
    BridgeState,
    mpsc::Receiver<ClientFrame>,
    mpsc::Receiver<TgOutbound>,
    Uuid,
) {
    let (ws_out_tx, ws_out_rx) = mpsc::channel(64);
    let (tg_out_tx, tg_out_rx) = mpsc::channel(64);
    let (internal_tx, _internal_rx) = mpsc::channel(64);
    let cfg = TelegramConfig {
        bot_token_env: "TELEGRAM_TOKEN".to_owned(),
        allowed_chat_ids: vec![42, 43],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let api = TelegramApi::new("tok".to_owned()).expect("api");
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-tg-test"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    let sid = Uuid::new_v4();
    state.session_origin_chat.insert(sid, 42);
    (state, ws_out_rx, tg_out_rx, sid)
}

fn tg_msg(chat_id: i64, message_id: i64, text: Option<&str>, reply_to: Option<i64>) -> TgMessage {
    TgMessage {
        message_id: Some(message_id),
        chat: TgChat {
            id: chat_id,
            chat_type: Some("private".to_owned()),
            username: None,
            first_name: None,
        },
        from: Some(TgUser { id: chat_id }),
        text: text.map(str::to_owned),
        caption: None,
        photo: None,
        voice: None,
        document: None,
        audio: None,
        video: None,
        media_group_id: None,
        reply_to_message: reply_to.map(|message_id| TgReplyRef {
            message_id,
            ..TgReplyRef::default()
        }),
        location: None,
        venue: None,
    }
}

fn tg_press(data: &str, message_id: i64) -> TgCallbackQuery {
    TgCallbackQuery {
        id: format!("cb-{message_id}"),
        from: TgUser { id: 42 },
        message: Some(tg_msg(42, message_id, None, None)),
        data: Some(data.to_owned()),
    }
}

/// Sends a prompt event and confirms its delivery; returns the prompt text and keyboard.
async fn tg_post_prompt(
    state: &mut BridgeState,
    tg_out_rx: &mut mpsc::Receiver<TgOutbound>,
    event: SessionEvent,
    message_id: i64,
) -> (String, InlineKeyboardMarkup) {
    state
        .handle_server_frame(ServerFrame::Event { event })
        .await;
    let Some(TgOutbound::SendMessage {
        chat_id: 42,
        text,
        reply_markup: Some(markup),
        perm_request_id: Some(request_id),
        ..
    }) = tg_out_rx.try_recv().ok()
    else {
        panic!("expected a prompt with an inline keyboard");
    };
    state
        .handle_internal_event(BridgeInternal::PermissionMessageSent {
            request_id,
            chat_id: 42,
            message_id,
            prompt_text: text.clone(),
        })
        .await;
    (text, markup)
}

#[tokio::test]
async fn telegram_questions_mix_buttons_and_text_replies() {
    use crate::interactive::fixtures;
    let (mut state, mut ws_out_rx, mut tg_out_rx, sid) = tg_prompt_state();

    let (text, markup) = tg_post_prompt(
        &mut state,
        &mut tg_out_rx,
        fixtures::ask_event(sid, 1, "req-q"),
        500,
    )
    .await;
    assert!(text.contains("1. Color\nWhich color?\n  1. Red - Warm\n  2. Blue - Cool"));
    assert!(text.contains("(Multiple choice: pick one or more.)"));
    assert!(text.contains("1: 2\n2: 1,3"));
    // Only the single-select question gets buttons; every payload fits 64 bytes.
    assert_eq!(markup.inline_keyboard.len(), 1);
    let row = &markup.inline_keyboard[0];
    assert_eq!(row[0].text, "Q1: Red");
    assert_eq!(row[1].text, "Q1: Blue");
    assert!(
        row.iter()
            .all(|b| b.callback_data.len() <= TELEGRAM_CALLBACK_MAX_BYTES)
    );

    // Plain chat elsewhere is never swallowed.
    assert!(!state.try_answer_prompt(43, None, "hello").await);

    // Button for question 1: progress is shown, nothing is sent to the daemon yet.
    state
        .handle_callback_query(tg_press(&row[1].callback_data, 500))
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::AnswerCallback { text: Some(ref t), .. }) if t.starts_with("Saved")
    ));
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::EditMessage { chat_id: 42, message_id: 500, ref text, reply_markup: Some(ref kb) })
            if text.contains("1. Color: Blue") && text.contains("2. Toppings: (waiting)")
                && kb.inline_keyboard.is_empty()
    ));
    assert!(ws_out_rx.try_recv().is_err());

    // Text for the remaining multi-select question completes the answers.
    state
        .handle_message(tg_msg(42, 501, Some("1,3"), None))
        .await;
    let Some(ClientFrame::AnswerQuestion {
        session_id,
        request_id,
        answers,
    }) = ws_out_rx.try_recv().ok()
    else {
        panic!("expected AnswerQuestion");
    };
    assert_eq!(session_id, sid);
    assert_eq!(request_id, "req-q");
    assert_eq!(answers["Which color?"], "Blue");
    assert_eq!(answers["Which toppings?"], "Cheese, Olives");
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::EditMessage { message_id: 500, ref text, reply_markup: None, .. })
            if text.contains("Answered:\nColor: Blue\nToppings: Cheese, Olives")
    ));
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, ref text, .. }) if text == "Answer sent."
    ));

    // Once answered, the next message is regular chat again.
    assert!(!state.try_answer_prompt(42, None, "thanks").await);

    // Invalid multi-line reply: a hint, nothing sent.
    let _ = tg_post_prompt(
        &mut state,
        &mut tg_out_rx,
        fixtures::ask_event(sid, 2, "req-q2"),
        510,
    )
    .await;
    assert!(
        state
            .try_answer_prompt(42, Some(510), "no numbers here")
            .await
    );
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { ref text, .. }) if text.contains("question number")
    ));
    assert!(ws_out_rx.try_recv().is_err());
}

#[tokio::test]
async fn telegram_plan_review_and_withdrawn_prompts() {
    use crate::interactive::fixtures;
    let (mut state, mut ws_out_rx, mut tg_out_rx, sid) = tg_prompt_state();

    let (text, markup) = tg_post_prompt(
        &mut state,
        &mut tg_out_rx,
        fixtures::plan_event(sid, 1, "req-p"),
        600,
    )
    .await;
    assert!(text.starts_with("Plan ready for review\n\n# Plan\n1. Write tests"));
    let buttons: Vec<&InlineKeyboardButton> = markup.inline_keyboard.iter().flatten().collect();
    assert_eq!(buttons.len(), 3);
    assert_eq!(buttons[0].text, "Approve & auto-accept edits");
    assert_eq!(buttons[2].text, "Keep planning");
    // A plan alone does not swallow chat messages.
    assert!(!state.try_answer_prompt(42, None, "hello").await);

    // "Keep planning" asks for feedback; the next message is that feedback.
    state
        .handle_callback_query(tg_press(&buttons[2].callback_data, 600))
        .await;
    let _ = tg_out_rx.try_recv(); // callback toast
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::EditMessage { message_id: 600, ref text, reply_markup: Some(_), .. })
            if text.contains("Keep planning: send your feedback")
    ));
    state
        .handle_message(tg_msg(42, 601, Some("Add tests first"), None))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::Reject { reason: Some(ref r) }, .. })
            if request_id == "req-p" && r == "Add tests first"
    ));
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::EditMessage { message_id: 600, ref text, reply_markup: None, .. })
            if text.ends_with("Keep planning. Feedback: Add tests first")
    ));
    let _ = tg_out_rx.try_recv(); // confirmation

    // Approve buttons map to AllowAlways / AllowOnce.
    let (_, markup) = tg_post_prompt(
        &mut state,
        &mut tg_out_rx,
        fixtures::plan_event(sid, 2, "req-p2"),
        610,
    )
    .await;
    state
        .handle_callback_query(tg_press(&markup.inline_keyboard[0][0].callback_data, 610))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::AllowAlways, .. })
            if request_id == "req-p2"
    ));
    while tg_out_rx.try_recv().is_ok() {}

    // Withdrawn by the engine: buttons cleared with a note, text no longer captured.
    let _ = tg_post_prompt(
        &mut state,
        &mut tg_out_rx,
        fixtures::ask_event(sid, 3, "req-c"),
        620,
    )
    .await;
    state
        .handle_server_frame(ServerFrame::Event {
            event: fixtures::cancelled_event(sid, 4, "req-c"),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::EditMessage { message_id: 620, ref text, reply_markup: None, .. })
            if text.ends_with("Withdrawn (interrupted).")
    ));
    assert!(!state.try_answer_prompt(42, None, "1: 1").await);

    // Withdrawn while still in flight: the queued retry is dropped and the message is
    // cleared once it lands.
    state
        .handle_server_frame(ServerFrame::Event {
            event: fixtures::ask_event(sid, 5, "req-f"),
        })
        .await;
    let _ = tg_out_rx.try_recv();
    state
        .handle_server_frame(ServerFrame::Event {
            event: fixtures::cancelled_event(sid, 6, "req-f"),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::DropPermissionPrompt { ref request_id }) if request_id == "req-f"
    ));
    state
        .handle_internal_event(BridgeInternal::PermissionMessageSent {
            request_id: "req-f".to_owned(),
            chat_id: 42,
            message_id: 630,
            prompt_text: "question".to_owned(),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::EditMessage { message_id: 630, ref text, reply_markup: None, .. })
            if text == "question\n\nWithdrawn (interrupted)."
    ));
}

#[tokio::test]
async fn telegram_always_button_only_with_suggestions() {
    use crate::interactive::fixtures;
    let (mut state, _ws_out_rx, mut tg_out_rx, sid) = tg_prompt_state();

    let (_, markup) = tg_post_prompt(
        &mut state,
        &mut tg_out_rx,
        fixtures::bash_event(sid, 1, "req-a", false),
        700,
    )
    .await;
    let labels: Vec<&str> = markup
        .inline_keyboard
        .iter()
        .flatten()
        .map(|b| b.text.as_str())
        .collect();
    assert_eq!(labels, ["Allow Once", "Deny"]);

    let (_, markup) = tg_post_prompt(
        &mut state,
        &mut tg_out_rx,
        fixtures::bash_event(sid, 2, "req-b", true),
        701,
    )
    .await;
    assert_eq!(markup.inline_keyboard.len(), 2);
    assert_eq!(
        markup.inline_keyboard[1][0].text,
        "Always allow Bash(npm test:*)"
    );
    assert!(
        markup.inline_keyboard[1][0]
            .callback_data
            .starts_with("perm:always:")
    );

    // Resolved in another client: plain permissions just lose their buttons.
    state
        .handle_server_frame(ServerFrame::Event {
            event: fixtures::decision_event(sid, 3, "req-b"),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::ClearReplyMarkup {
            chat_id: 42,
            message_id: 701
        })
    ));
}

#[tokio::test]
async fn telegram_replay_withdraws_prompts_the_daemon_forgot() {
    use crate::interactive::fixtures;
    let (mut state, _ws_out_rx, mut tg_out_rx, sid) = tg_prompt_state();
    let _ = tg_post_prompt(
        &mut state,
        &mut tg_out_rx,
        fixtures::ask_event(sid, 1, "req-r"),
        800,
    )
    .await;
    assert!(state.prompts.get("req-r").is_some());

    // After a daemon restart the replay lists no pending prompt: stop capturing text.
    state
        .handle_server_frame(ServerFrame::Replay {
            session_id: sid,
            events: Vec::new(),
            pending_permissions: Vec::new(),
            window: None,
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::EditMessage { message_id: 800, ref text, reply_markup: None, .. })
            if text.ends_with("Withdrawn (no longer pending).")
    ));
    assert!(!state.try_answer_prompt(42, None, "1: 1").await);
}

#[tokio::test]
async fn needs_command_lists_with_buttons_and_acts() {
    use hespa_proto::{NeedsYouAction, NeedsYouSnapshot};

    assert_eq!(
        parse_command("/needs"),
        Some(TelegramCommand::Needs { arg: String::new() })
    );
    assert_eq!(
        parse_command("/needs@hespa_bot deny perm:1 no"),
        Some(TelegramCommand::Needs {
            arg: "deny perm:1 no".to_owned()
        })
    );

    let api = TelegramApi::new("123456:NEEDS_TEST_TOKEN".to_owned())
        .expect("TelegramApi should construct");
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(32);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(32);
    let (internal_tx, _internal_rx) = mpsc::channel(4);
    let cfg = TelegramConfig {
        bot_token_env: "TG_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-test-media"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    // The bridge asks for the chats stored with sessions (daemon restarts).
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::ListChannelChats { .. })
    ));
    while ws_out_rx.try_recv().is_ok() {}
    while tg_out_rx.try_recv().is_ok() {}

    state
        .handle_command(42, TelegramCommand::Needs { arg: String::new() })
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
    let Some(TgOutbound::SendMessage {
        chat_id: 42,
        text,
        reply_markup: Some(markup),
        ..
    }) = tg_out_rx.try_recv().ok()
    else {
        panic!("expected the /needs list with an inline keyboard");
    };
    assert!(text.contains("1. ! Permission"));
    assert!(text.contains("perm:11111111"));
    assert_eq!(markup.inline_keyboard.len(), 3);
    let deny = &markup.inline_keyboard[0][2];
    assert_eq!(deny.text, "1 Deny");
    assert!(deny.callback_data.len() <= TELEGRAM_CALLBACK_MAX_BYTES);

    // Tapping "1 Deny" answers the permission item through the daemon.
    let cb = TgCallbackQuery {
        id: "cb-needs".to_owned(),
        from: TgUser { id: 42 },
        message: None,
        data: Some(deny.callback_data.clone()),
    };
    state.handle_callback_query(cb).await;
    let perm_id = snapshot.items[0].id.clone();
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::NeedsYouAct { ref item_id, host: None, action: NeedsYouAction::Deny { reason: None } })
            if *item_id == perm_id
    ));
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::AnswerCallback { ref callback_query_id, .. }) if callback_query_id == "cb-needs"
    ));
    state
        .handle_server_frame(ServerFrame::NeedsYouActed {
            item_id: perm_id.clone(),
            host: None,
            detail: "Denied.".to_owned(),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, ref text, .. }) if text.ends_with("Denied.")
    ));

    // Text form with a prefix of the listed id.
    state
        .handle_command(
            42,
            TelegramCommand::Needs {
                arg: "reply kanban:2222 go ahead".to_owned(),
            },
        )
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::NeedsYouAct { ref item_id, action: NeedsYouAction::Reply { ref message }, .. })
            if item_id.starts_with("kanban:22222222-") && message == "go ahead"
    ));

    // Unknown button tokens and an empty queue.
    let stale = TgCallbackQuery {
        id: "cb-stale".to_owned(),
        from: TgUser { id: 42 },
        message: None,
        data: Some("ny:0123456789ab:a".to_owned()),
    };
    state.handle_callback_query(stale).await;
    assert!(ws_out_rx.try_recv().is_err());
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::AnswerCallback { text: Some(ref t), .. }) if t.contains("/needs")
    ));
    state
        .handle_command(42, TelegramCommand::Needs { arg: String::new() })
        .await;
    let _ = ws_out_rx.try_recv();
    state
        .handle_server_frame(ServerFrame::NeedsYou {
            snapshot: NeedsYouSnapshot::default(),
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, ref text, reply_markup: None, .. })
            if text == "Nothing needs you right now."
    ));
}

fn tg_route_state(
    allowed_chat_ids: Vec<i64>,
    push_postfach: bool,
) -> (
    BridgeState,
    mpsc::Receiver<ClientFrame>,
    mpsc::Receiver<TgOutbound>,
) {
    let (ws_out_tx, ws_out_rx) = mpsc::channel(64);
    let (tg_out_tx, tg_out_rx) = mpsc::channel(64);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = TelegramConfig {
        bot_token_env: "TELEGRAM_TOKEN".to_owned(),
        allowed_chat_ids,
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach,
    };
    let api = TelegramApi::new("tok".to_owned()).expect("api");
    let state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-tg-test"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    (state, ws_out_rx, tg_out_rx)
}

fn tg_text(chat_id: i64, sender: i64, text: &str) -> TgMessage {
    TgMessage {
        message_id: Some(1),
        chat: TgChat {
            id: chat_id,
            chat_type: Some(if chat_id < 0 { "group" } else { "private" }.to_owned()),
            username: None,
            first_name: None,
        },
        from: Some(TgUser { id: sender }),
        text: Some(text.to_owned()),
        caption: None,
        photo: None,
        voice: None,
        document: None,
        audio: None,
        video: None,
        media_group_id: None,
        reply_to_message: None,
        location: None,
        venue: None,
    }
}

/// Session id of the next `SendMessage` frame (skipping subscribes).
fn next_sent_session(ws_out_rx: &mut mpsc::Receiver<ClientFrame>) -> Option<Uuid> {
    while let Ok(frame) = ws_out_rx.try_recv() {
        if let ClientFrame::SendMessage { session_id, .. } = frame {
            return Some(session_id);
        }
    }
    None
}

fn drain_digests(tg_out_rx: &mut mpsc::Receiver<TgOutbound>) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    while let Ok(item) = tg_out_rx.try_recv() {
        if let TgOutbound::InboxDigest { chat_id, text } = item {
            out.push((chat_id, text));
        }
    }
    out
}

#[tokio::test]
async fn telegram_routes_pick_bot_per_chat_user_and_pin_sessions() {
    use crate::common::route_fixtures::{bot, route, session};
    let tg = ChannelKind::Telegram;
    let (state, mut ws_out_rx, _tg_out_rx) = tg_route_state(vec![42, -500], false);
    let mut state = state.with_routes(vec![
        route(
            tg,
            "-500",
            None,
            Some("research"),
            Some("weekly report"),
            false,
        ),
        route(tg, "-500", Some("7"), Some("ops"), Some("main"), false),
        route(ChannelKind::Slack, "42", None, Some("ops"), None, false),
        // Routing is under test here, not mention gating.
        ChannelRoute {
            require_mention: Some(false),
            ..route(tg, "-500", None, None, None, false)
        },
    ]);
    state.handle_ws_event(WsBridgeEvent::Connected).await;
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

    // Chat-wide route: bot `research`, pinned to its "Weekly Report" thread.
    state.handle_message(tg_text(-500, 8, "status?")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(weekly_id));
    // A user-specific route wins over the chat-wide one.
    state.handle_message(tg_text(-500, 7, "deploy")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(mains["ops"]));
    // An explicit `@bot` prefix still wins; the pin belongs to the routed bot.
    state.handle_message(tg_text(-500, 8, "@coder hi")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
    // Unrouted chats (and other channels' routes) keep `default_bot`.
    state.handle_message(tg_text(42, 42, "hello")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
    // `/main` overrides the pin for this chat.
    state.handle_message(tg_text(-500, 8, "/main")).await;
    state.handle_message(tg_text(-500, 8, "back to main")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(mains["research"]));
}

#[tokio::test]
async fn telegram_linked_identities_share_threads_and_latest_surface_gets_replies() {
    use crate::common::route_fixtures::{bot, session};
    use crate::continuity::{self, ChatContinuity, TEST_LINKS_LOCK};
    use hespa_proto::{IdentityGroup, IdentityRef};
    let _links = TEST_LINKS_LOCK.lock().await;
    let (mut state, mut ws_out_rx, mut tg_out_rx) = tg_route_state(vec![42, 43], false);
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    let b = bot("coder");
    let bot_id = b.id;
    let main = session(bot_id, "main", "Main");
    let thread = session(bot_id, "thread", "Research");
    let (main_id, thread_id) = (main.id, thread.id);
    state
        .handle_server_frame(ServerFrame::BotCreated {
            bot: b,
            main_session: main.clone(),
        })
        .await;
    state
        .handle_server_frame(ServerFrame::Sessions {
            bot_id,
            sessions: vec![main, thread],
        })
        .await;
    state.bots_loaded = true;
    state
        .handle_server_frame(ServerFrame::IdentityLinks {
            groups: vec![IdentityGroup {
                id: Uuid::new_v4(),
                identities: vec![
                    IdentityRef::new(ChannelKind::Telegram, "42"),
                    IdentityRef::new(ChannelKind::Slack, "U9"),
                ],
            }],
        })
        .await;
    while ws_out_rx.try_recv().is_ok() {}

    // The same person picked the "Research" thread in a Slack DM.
    let mut slack = ChatContinuity::new(ChannelKind::Slack);
    slack.note_dm_user("D9", "U9");
    slack.share_thread("D9", bot_id, Some(thread_id), Some(main_id));
    state.handle_message(tg_text(42, 42, "and now?")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(thread_id));
    // An unlinked chat keeps its own (main) session.
    state.handle_message(tg_text(43, 43, "hi")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(main_id));
    while tg_out_rx.try_recv().is_ok() {}

    let reply = |seq: i64| SessionEvent {
        seq,
        session_id: thread_id,
        ts: chrono::Utc::now(),
        payload: EventPayload::AssistantText {
            text: "Found it.".to_owned(),
            thinking_duration_ms: None,
        },
    };
    state.handle_session_event(reply(5)).await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, ref text, .. }) if text == "Found it."
    ));
    // The person's next turn came from Slack: replies go there, not to Telegram.
    state
        .handle_session_event(SessionEvent {
            seq: 6,
            session_id: thread_id,
            ts: chrono::Utc::now(),
            payload: EventPayload::TurnStarted {
                delivery_id: Uuid::new_v4(),
                origin: Some(hespa_proto::MessageOrigin::channel(
                    ChannelKind::Slack,
                    "D9",
                )),
            },
        })
        .await;
    state.handle_session_event(reply(6)).await;
    assert!(tg_out_rx.try_recv().is_err());

    // `/handoff` to chat 43 re-targets it to the thread and delivers replies there.
    state
        .handle_server_frame(ServerFrame::ChatRetargeted {
            channel: ChannelKind::Telegram,
            chat_id: "43".to_owned(),
            bot_id,
            session_id: thread_id,
        })
        .await;
    state.handle_session_event(reply(7)).await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 43, .. })
    ));
    state.handle_message(tg_text(43, 43, "next")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(thread_id));
    // Other channels' re-targets are ignored.
    state
        .handle_server_frame(ServerFrame::ChatRetargeted {
            channel: ChannelKind::Discord,
            chat_id: "42".to_owned(),
            bot_id,
            session_id: main_id,
        })
        .await;
    continuity::set_groups(&[]);
}

#[tokio::test]
async fn telegram_replies_quote_the_message_that_started_the_turn() {
    use crate::chat_core::testkit::assistant_text;
    use crate::common::route_fixtures::{bot, session};
    let (state, mut ws_out_rx, mut tg_out_rx) = tg_route_state(vec![42, -500], false);
    // Reply quoting is under test here, not mention gating.
    let mut state = state.with_routes(vec![ChannelRoute {
        require_mention: Some(false),
        ..crate::common::route_fixtures::route(
            ChannelKind::Telegram,
            "-500",
            None,
            None,
            None,
            false,
        )
    }]);
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    let b = bot("coder");
    let main = session(b.id, "main", "Main");
    state
        .handle_server_frame(ServerFrame::BotCreated {
            bot: b,
            main_session: main.clone(),
        })
        .await;
    state.bots_loaded = true;
    let with_id = |chat_id: i64, id: i64, text: &str| TgMessage {
        message_id: Some(id),
        ..tg_text(chat_id, chat_id.abs(), text)
    };
    let quotes = |state_rx: &mut mpsc::Receiver<TgOutbound>| {
        let mut out = Vec::new();
        while let Ok(item) = state_rx.try_recv() {
            if let TgOutbound::SendMessage { quote, .. } = item {
                out.push(quote);
            }
        }
        out
    };

    // Group: the first reply quotes the question, the second block does not.
    state.handle_message(with_id(-500, 10, "question")).await;
    assert_eq!(next_sent_session(&mut ws_out_rx), Some(main.id));
    let _ = quotes(&mut tg_out_rx);
    let mut seq = 0;
    for text in ["Part one.", "Part two."] {
        seq += 1;
        state
            .handle_session_event(assistant_text(main.id, seq, text))
            .await;
    }
    assert_eq!(quotes(&mut tg_out_rx), vec![Some(10), None]);

    // Private chat: no quote while the question is the newest message …
    state.handle_message(with_id(42, 20, "hi")).await;
    let _ = quotes(&mut tg_out_rx);
    seq += 1;
    state
        .handle_session_event(assistant_text(main.id, seq, "Hello."))
        .await;
    assert_eq!(quotes(&mut tg_out_rx), vec![None]);
    // … but a late reply after newer messages says what it answers.
    state.handle_message(with_id(42, 21, "first")).await;
    state.handle_message(with_id(42, 22, "/status")).await;
    let _ = quotes(&mut tg_out_rx);
    seq += 1;
    state
        .handle_session_event(assistant_text(main.id, seq, "Answer to first."))
        .await;
    assert_eq!(quotes(&mut tg_out_rx), vec![Some(21)]);
}

#[tokio::test]
async fn telegram_quote_goes_on_the_first_chunk_only() {
    let (base, bodies, server) = scripted_http_server(vec![TG_OK, TG_OK]).await;
    let api = TelegramApi::with_base_url("tok".to_owned(), base).expect("api");
    let chunks = vec!["one".to_owned(), "two".to_owned()];
    api.send_chunks(42, &chunks, None, Some(7))
        .await
        .expect("sent");
    server.await.expect("server");
    let bodies = bodies.lock().expect("lock").clone();
    assert_eq!(
        bodies[0]["reply_parameters"],
        json!({ "message_id": 7, "allow_sending_without_reply": true })
    );
    assert!(bodies[1].get("reply_parameters").is_none());
}

#[tokio::test]
async fn telegram_channel_delivery_is_fail_closed_and_defaults_to_private_chats() {
    use crate::common::route_fixtures::delivery;
    let tg = ChannelKind::Telegram;
    // push_postfach = false: targeted deliveries are sent anyway.
    let (mut state, mut ws_out_rx, mut tg_out_rx) = tg_route_state(vec![42, -500, 77], false);
    let bot_id = Uuid::new_v4();
    let mut results = move || {
        std::iter::from_fn(|| ws_out_rx.try_recv().ok())
            .filter_map(|f| match f {
                ClientFrame::ChannelDeliveryResult { chats, error, .. } => Some((chats, error)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    // A direct send with a file: text, then the upload, then (once the upload finished)
    // the result for the daemon. A failed upload fails the delivery.
    for upload_fails in [false, true] {
        let mut with_file = delivery(tg, Some("-500"), bot_id);
        with_file.files = vec![DeliverableFile {
            id: "d1".to_owned(),
            path: "/nonexistent/report.pdf".to_owned(),
            filename: "report.pdf".to_owned(),
            kind: DeliverableKind::Document,
            mime_type: "application/pdf".to_owned(),
            size_bytes: 4,
        }];
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: with_file,
            })
            .await;
        let mut reports = Vec::new();
        let mut sent = Vec::new();
        while let Ok(item) = tg_out_rx.try_recv() {
            match item {
                TgOutbound::InboxDigest { chat_id, text } => sent.push((chat_id, text)),
                TgOutbound::SendDeliverables {
                    chat_id,
                    files,
                    report,
                } => {
                    assert_eq!((chat_id, files.len()), (-500, 1));
                    reports.push(report.expect("channel_send waits for the upload"));
                }
                _ => {}
            }
        }
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, -500);
        assert!(sent[0].1.contains("Morning briefing"));
        assert!(sent[0].1.contains("3 PRs need review."));
        assert_eq!(reports.len(), 1);
        tokio::task::yield_now().await;
        assert!(results().is_empty(), "no result before the upload finished");
        let failed = if upload_fails {
            vec!["report.pdf: file too large".to_owned()]
        } else {
            Vec::new()
        };
        for report in reports {
            let _ = report.send(failed.clone());
        }
        let mut got = Vec::new();
        for _ in 0..100 {
            got = results();
            if !got.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        if upload_fails {
            assert_eq!(got.len(), 1, "{got:?}");
            assert!(got[0].0.is_empty());
            assert!(
                got[0]
                    .1
                    .as_deref()
                    .is_some_and(|e| e.contains("report.pdf: file too large")),
                "{got:?}"
            );
        } else {
            assert_eq!(got, vec![(vec!["-500".to_owned()], None)]);
        }
    }

    // Not allowlisted / not a chat id / another channel: dropped.
    for chat in [Some("999"), Some("not-a-number")] {
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: delivery(tg, chat, bot_id),
            })
            .await;
    }
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(ChannelKind::Slack, Some("42"), bot_id),
        })
        .await;
    assert!(drain_digests(&mut tg_out_rx).is_empty());
    let refused = results();
    assert_eq!(
        refused.len(),
        2,
        "other channels are not answered: {refused:?}"
    );
    assert!(refused.iter().all(|(chats, err)| {
        chats.is_empty()
            && err
                .as_deref()
                .is_some_and(|e| e.contains("allowed_chat_ids"))
    }));

    // No chat: the Inbox targets (private chats only).
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(tg, None, bot_id),
        })
        .await;
    let chats: Vec<i64> = drain_digests(&mut tg_out_rx)
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(chats, vec![42, 77]);
    assert_eq!(
        results(),
        vec![(vec!["42".to_owned(), "77".to_owned()], None)]
    );
}

#[tokio::test]
async fn telegram_inbox_push_goes_to_private_chats_or_inbox_routes_only() {
    use crate::common::route_fixtures::{postfach_item, route};
    let tg = ChannelKind::Telegram;
    let (mut state, _ws_out_rx, mut tg_out_rx) = tg_route_state(vec![42, -500, 77], true);
    let bot_id = Uuid::new_v4();

    // Default: private chats only, never groups.
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    let sent = drain_digests(&mut tg_out_rx);
    assert_eq!(
        sent.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
        vec![42, 77]
    );
    assert!(sent[0].1.contains("Nightly build green"));

    // push = false: record only.
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: false,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    assert!(drain_digests(&mut tg_out_rx).is_empty());

    // An `inbox = true` route: exactly the routed (allowlisted) chats.
    let mut state = state.with_routes(vec![
        route(tg, "-500", None, None, None, true),
        route(tg, "555", None, None, None, true),
    ]);
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    assert_eq!(
        drain_digests(&mut tg_out_rx)
            .iter()
            .map(|(c, _)| *c)
            .collect::<Vec<_>>(),
        vec![-500]
    );

    // push_postfach = false disables Inbox pushes entirely.
    state.config.push_postfach = false;
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    assert!(drain_digests(&mut tg_out_rx).is_empty());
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
async fn telegram_replies_follow_the_origin_of_each_turn() {
    use crate::chat_core::testkit::{assistant_text, permission_request, turn_started};
    use crate::common::route_fixtures::{bot, route, session};
    use hespa_proto::MessageOrigin;
    let tg = |chat: &str| Some(MessageOrigin::channel(ChannelKind::Telegram, chat));
    let sent_texts = |rx: &mut mpsc::Receiver<TgOutbound>| {
        let mut out = Vec::new();
        while let Ok(item) = rx.try_recv() {
            if let TgOutbound::SendMessage { chat_id, text, .. } = item {
                out.push((chat_id, text));
            }
        }
        out
    };

    for mirror in [false, true] {
        let (state, mut ws_out_rx, mut tg_out_rx) = tg_route_state(vec![42], false);
        let mut mirror_route = route(ChannelKind::Telegram, "42", None, None, None, false);
        mirror_route.mirror = mirror;
        let mut state = state.with_routes(vec![mirror_route]);
        state.handle_ws_event(WsBridgeEvent::Connected).await;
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

        // The chat writes: the message names its origin and the reply comes back.
        state.handle_message(tg_text(42, 42, "hello")).await;
        let origin = std::iter::from_fn(|| ws_out_rx.try_recv().ok()).find_map(|f| match f {
            ClientFrame::SendMessage { origin, .. } => Some(origin),
            _ => None,
        });
        assert_eq!(origin, Some(tg("42")));
        let _ = sent_texts(&mut tg_out_rx);
        state
            .handle_session_event(turn_started(sid, 1, tg("42")))
            .await;
        state
            .handle_session_event(assistant_text(sid, 2, "Hi there."))
            .await;
        assert_eq!(
            sent_texts(&mut tg_out_rx),
            vec![(42, "Hi there.".to_owned())]
        );

        // The user continues from the TUI: the turn, its prompt and daemon-queued follow-ups
        // stay local unless the chat mirrors every reply.
        state
            .handle_session_event(turn_started(sid, 3, Some(MessageOrigin::Local)))
            .await;
        state
            .handle_session_event(assistant_text(sid, 4, "Local answer."))
            .await;
        state
            .handle_session_event(permission_request(sid, 5, "req-local"))
            .await;
        state.handle_session_event(turn_started(sid, 6, None)).await;
        state
            .handle_session_event(assistant_text(sid, 7, "Goal step."))
            .await;
        state
            .handle_session_event(turn_started(sid, 8, Some(MessageOrigin::Job)))
            .await;
        state
            .handle_session_event(assistant_text(sid, 9, "Job output."))
            .await;
        let local: Vec<String> = sent_texts(&mut tg_out_rx)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        if mirror {
            assert!(local.contains(&"Local answer.".to_owned()), "{local:?}");
            assert!(local.iter().any(|t| t.contains("cargo test")), "{local:?}");
            assert!(local.contains(&"Job output.".to_owned()), "{local:?}");
        } else {
            assert!(local.is_empty(), "{local:?}");
        }

        // Missed events after a reconnect follow the same rule.
        state
            .handle_server_frame(ServerFrame::Replay {
                session_id: sid,
                events: vec![
                    turn_started(sid, 10, Some(MessageOrigin::Local)),
                    assistant_text(sid, 11, "Missed local."),
                ],
                pending_permissions: Vec::new(),
                window: None,
            })
            .await;
        let missed = sent_texts(&mut tg_out_rx);
        assert_eq!(missed.len(), usize::from(mirror), "{missed:?}");

        // The chat writes again: its replies come back.
        state
            .handle_session_event(turn_started(sid, 12, tg("42")))
            .await;
        state
            .handle_session_event(assistant_text(sid, 13, "Back on Telegram."))
            .await;
        assert_eq!(
            sent_texts(&mut tg_out_rx),
            vec![(42, "Back on Telegram.".to_owned())]
        );
    }
}

#[tokio::test]
async fn telegram_turn_keeps_its_chat_when_a_local_message_is_queued_behind_it() {
    use crate::chat_core::testkit::{
        assistant_text, permission_request, turn_complete, turn_started, user_message,
    };
    use crate::common::route_fixtures::{bot, session};
    use hespa_proto::MessageOrigin;
    let (mut state, _ws_out_rx, mut tg_out_rx) = tg_route_state(vec![42], false);
    state.handle_ws_event(WsBridgeEvent::Connected).await;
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
    state.handle_message(tg_text(42, 42, "run the tests")).await;
    let mut sent = || {
        let mut out = Vec::new();
        while let Ok(item) = tg_out_rx.try_recv() {
            if let TgOutbound::SendMessage { chat_id, text, .. } = item {
                out.push((chat_id, text));
            }
        }
        out
    };
    let _ = sent();
    let tg = Some(MessageOrigin::channel(ChannelKind::Telegram, "42"));

    // The Telegram turn runs; a TUI message is queued behind it.
    let tg_delivery = Uuid::new_v4();
    let mut queued_tg = user_message(sid, 1, tg.clone());
    if let EventPayload::UserMessage { delivery_id, .. } = &mut queued_tg.payload {
        *delivery_id = tg_delivery;
    }
    state.handle_session_event(queued_tg).await;
    state.handle_session_event(turn_started(sid, 2, tg)).await;
    state
        .handle_session_event(assistant_text(sid, 3, "Running them now."))
        .await;
    state
        .handle_session_event(user_message(sid, 4, Some(MessageOrigin::Local)))
        .await;
    // The rest of the Telegram turn still goes to Telegram: blocks, prompt, final.
    state
        .handle_session_event(assistant_text(sid, 5, "Two failures."))
        .await;
    state
        .handle_session_event(permission_request(sid, 6, "req-tg"))
        .await;
    state
        .handle_session_event(assistant_text(sid, 7, "Fixed, all green."))
        .await;
    state
        .handle_session_event(turn_complete(sid, 8, Some("Fixed, all green.")))
        .await;
    let texts: Vec<String> = sent()
        .into_iter()
        .map(|(c, t)| {
            assert_eq!(c, 42);
            t
        })
        .collect();
    assert_eq!(texts[0], "Running them now.");
    assert_eq!(texts[1], "Two failures.");
    assert!(texts[2].contains("cargo test"), "{texts:?}");
    assert_eq!(texts[3], "Fixed, all green.");
    assert_eq!(texts.len(), 4, "{texts:?}");

    // The queued local message's own turn stays local.
    state
        .handle_session_event(turn_started(sid, 9, Some(MessageOrigin::Local)))
        .await;
    state
        .handle_session_event(assistant_text(sid, 10, "Local answer."))
        .await;
    state
        .handle_session_event(turn_complete(sid, 11, Some("Local answer.")))
        .await;
    assert!(sent().is_empty());
}

#[tokio::test]
async fn group_messages_reach_the_bot_only_when_they_address_it() {
    use crate::common::route_fixtures::{bot, route, session};
    let (mut state, mut ws_out_rx, _tg_out_rx) = tg_route_state(vec![42, -500], false);
    // The bot's own id is the token prefix; its username comes from `getMe`.
    state.api = TelegramApi::new("777:SECRET".to_owned()).expect("api");
    state
        .handle_internal_event(BridgeInternal::BotUsername("hespa_bot".to_owned()))
        .await;
    state.handle_ws_event(WsBridgeEvent::Connected).await;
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

    // Group chatter is ignored; a private chat is not gated.
    state
        .handle_message(tg_text(-500, 7, "lunch at noon?"))
        .await;
    assert!(sent(&mut ws_out_rx).is_empty());
    state
        .handle_message(tg_text(42, 42, "direct question"))
        .await;
    assert_eq!(sent(&mut ws_out_rx), ["direct question"]);

    // A mention (stripped), a reply to the bot and an `@bot` prefix address it; a reply to
    // someone else does not.
    state
        .handle_message(tg_text(-500, 7, "@Hespa_Bot run the tests"))
        .await;
    let reply_to = |from: i64| TgReplyRef {
        message_id: 5,
        from: Some(TgUser { id: from }),
        ..TgReplyRef::default()
    };
    state
        .handle_message(TgMessage {
            reply_to_message: Some(reply_to(777)),
            ..tg_text(-500, 7, "and the linter")
        })
        .await;
    state
        .handle_message(TgMessage {
            reply_to_message: Some(reply_to(8)),
            ..tg_text(-500, 7, "agreed")
        })
        .await;
    state
        .handle_message(tg_text(-500, 7, "@coder deploy"))
        .await;
    assert_eq!(
        sent(&mut ws_out_rx),
        ["run the tests", "and the linter", "deploy"]
    );

    // `require_mention = false` on a route opens the group again.
    let mut state = state.with_routes(vec![ChannelRoute {
        require_mention: Some(false),
        ..route(ChannelKind::Telegram, "-500", None, None, None, false)
    }]);
    state
        .handle_message(tg_text(-500, 7, "lunch at noon?"))
        .await;
    assert_eq!(sent(&mut ws_out_rx), ["lunch at noon?"]);
}

/// A second chat writing to the session (it becomes the session's latest chat) must not
/// take the replies of a turn the first chat started.
#[tokio::test]
async fn telegram_turn_replies_go_to_the_chat_that_started_the_turn() {
    use crate::chat_core::testkit::{assistant_text, turn_started};
    use hespa_proto::MessageOrigin;
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = TelegramConfig {
        bot_token_env: "TELEGRAM_TOKEN".to_owned(),
        allowed_chat_ids: vec![42, 77],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let api = TelegramApi::new("tok".to_owned()).expect("api");
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-tg-test"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    let sid = Uuid::new_v4();
    state
        .handle_session_event(turn_started(
            sid,
            1,
            Some(MessageOrigin::channel(ChannelKind::Telegram, "42")),
        ))
        .await;
    // Chat 77 wrote to the same session meanwhile.
    state.session_origin_chat.insert(sid, 77);
    state
        .handle_session_event(assistant_text(sid, 2, "Two failures."))
        .await;
    let mut chats = Vec::new();
    while let Ok(out) = tg_out_rx.try_recv() {
        if let TgOutbound::SendMessage { chat_id, .. } = out {
            chats.push(chat_id);
        }
    }
    assert_eq!(chats, vec![42]);
}

#[tokio::test]
async fn stored_session_chats_get_replies_after_a_daemon_restart() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (tg_out_tx, mut tg_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = TelegramConfig {
        bot_token_env: "TELEGRAM_TOKEN".to_owned(),
        allowed_chat_ids: vec![42],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        whisper_cmd: None,
        push_postfach: false,
    };
    let api = TelegramApi::new("tok".to_owned()).expect("api");
    let mut state = BridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-tg-test"),
        api,
        ws_out_tx,
        tg_out_tx,
        internal_tx,
    );
    // A fresh bridge (the daemon restarted) knows no session yet and asks for the chats.
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::ListChannelChats {
            channel: ChannelKind::Telegram
        })
    ));

    let (sid, other) = (Uuid::new_v4(), Uuid::new_v4());
    let chat = |session_id: Uuid, chat: &str| hespa_proto::ChannelSessionChat {
        session_id,
        bot_id: Uuid::new_v4(),
        chat: chat.to_owned(),
        last_seq: 7,
        updated_at: chrono::Utc::now(),
    };
    state
        .handle_server_frame(ServerFrame::ChannelChats {
            channel: ChannelKind::Telegram,
            // A chat that is no longer allowed is skipped.
            chats: vec![chat(sid, "42"), chat(other, "-999")],
        })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::Subscribe { session_id, after_seq: 7, .. }) if session_id == sid
    ));
    assert!(ws_out_rx.try_recv().is_err());

    // A turn that resumed after the restart answers in the chat; older events do not.
    let event = |seq: i64, text: &str| -> SessionEvent {
        serde_json::from_value(json!({
            "seq": seq,
            "session_id": sid,
            "ts": "2026-12-06T00:00:02Z",
            "payload": { "kind": "assistant_text", "text": text }
        }))
        .expect("event")
    };
    state
        .handle_server_frame(ServerFrame::Replay {
            session_id: sid,
            events: vec![event(7, "already delivered"), event(8, "resumed reply")],
            pending_permissions: Vec::new(),
            window: None,
        })
        .await;
    assert!(matches!(
        tg_out_rx.try_recv().ok(),
        Some(TgOutbound::SendMessage { chat_id: 42, ref text, .. }) if text == "resumed reply"
    ));
    assert!(tg_out_rx.try_recv().is_err());
}
