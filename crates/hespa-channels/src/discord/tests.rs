use super::*;

#[test]
fn chunk_splitting_respects_1950_char_limit_and_utf8_boundaries() {
    assert!(split_discord_message("", DISCORD_CHUNK_LIMIT).is_empty());

    let short = "Hello Discord 🦀";
    assert_eq!(
        split_discord_message(short, DISCORD_CHUNK_LIMIT),
        vec![short.to_owned()]
    );

    // Multi-byte UTF-8 emojis (4 bytes each, 1 char each): 4,500 chars -> 3 chunks (1950, 1950, 600).
    let emoji_wall: String = std::iter::repeat_n('🦀', 4_500).collect();
    let chunks = split_discord_message(&emoji_wall, DISCORD_CHUNK_LIMIT);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0].chars().count(), 1_950);
    assert_eq!(chunks[1].chars().count(), 1_950);
    assert_eq!(chunks[2].chars().count(), 600);
    assert_eq!(chunks.concat(), emoji_wall);

    // Prefers newline boundary in the second half of the chunk without losing content.
    let line = "äöüß-discord-line\n";
    let repeated = line.repeat(180); // 18 chars * 180 = 3,240 chars
    let nl_chunks = split_discord_message(&repeated, DISCORD_CHUNK_LIMIT);
    assert_eq!(nl_chunks.len(), 2);
    assert!(nl_chunks[0].ends_with('\n'));
    assert!(nl_chunks[0].chars().count() <= DISCORD_CHUNK_LIMIT);
    assert!(nl_chunks[1].chars().count() <= DISCORD_CHUNK_LIMIT);
    assert_eq!(nl_chunks.concat(), repeated);
}

#[test]
fn channel_allowlist_strictly_filters_channels() {
    // Empty allowlist denies every channel (safe pairing default).
    assert!(!is_channel_authorized(&[], "123456789012345678"));
    assert!(!is_channel_authorized(&[], ""));

    let allowlist = vec![
        "111111111111111111".to_owned(),
        " 222222222222222222 ".to_owned(),
    ];
    assert!(is_channel_authorized(&allowlist, "111111111111111111"));
    assert!(is_channel_authorized(&allowlist, "222222222222222222"));
    assert!(!is_channel_authorized(&allowlist, "333333333333333333"));
    assert!(!is_channel_authorized(&allowlist, ""));
    assert!(!is_channel_authorized(&allowlist, "   "));
}

#[test]
fn gateway_message_create_parsing_ignores_bots_and_routes_at_mentions() {
    // Human message with @bot routing.
    let human_frame = json!({
        "op": 0,
        "s": 42,
        "t": "MESSAGE_CREATE",
        "d": {
            "id": "9990001",
            "channel_id": "111111111111111111",
            "guild_id": "777777777777777777",
            "author": {
                "id": "555555555555555555",
                "username": "alice",
                "bot": false
            },
            "content": "@coder: inspect the latest failure"
        }
    })
    .to_string();

    let parsed = parse_gateway_message_create(&human_frame, Some("888888888888888888"));
    let msg = parsed.expect("human MESSAGE_CREATE should parse");
    assert_eq!(msg.channel_id, "111111111111111111");
    assert_eq!(msg.author.id, "555555555555555555");
    assert_eq!(
        parse_bot_routing(&msg.content, "hespa"),
        ("coder", "inspect the latest failure")
    );

    // Plain message falls back to default_bot.
    assert_eq!(
        parse_bot_routing("summarize today's PRs", "hespa"),
        ("hespa", "summarize today's PRs")
    );

    // Bot-authored message is ignored.
    let bot_frame = json!({
        "op": 0,
        "s": 43,
        "t": "MESSAGE_CREATE",
        "d": {
            "id": "9990002",
            "channel_id": "111111111111111111",
            "author": {
                "id": "666666666666666666",
                "username": "other-bot",
                "bot": true
            },
            "content": "@coder infinite loop attempt"
        }
    })
    .to_string();
    assert!(parse_gateway_message_create(&bot_frame, Some("888888888888888888")).is_none());

    // Self-authored message is ignored even if `bot` field is omitted.
    let self_frame = json!({
        "op": 0,
        "s": 44,
        "t": "MESSAGE_CREATE",
        "d": {
            "id": "9990003",
            "channel_id": "111111111111111111",
            "author": {
                "id": "888888888888888888",
                "username": "hespa-bot"
            },
            "content": "my own echo"
        }
    })
    .to_string();
    assert!(parse_gateway_message_create(&self_frame, Some("888888888888888888")).is_none());

    // Non-MESSAGE_CREATE events return None.
    let hello_frame = json!({
        "op": 10,
        "d": { "heartbeat_interval": 41250 }
    })
    .to_string();
    assert!(parse_gateway_message_create(&hello_frame, None).is_none());
}

#[test]
fn command_parser_handles_bots_thread_and_passthrough() {
    assert_eq!(parse_command("/bots"), Some(DiscordCommand::Bots));
    assert_eq!(
        parse_command("/thread Investigate flaky gateway"),
        Some(DiscordCommand::Thread {
            title: "Investigate flaky gateway".to_owned()
        })
    );
    assert_eq!(
        parse_command("/threads @coder"),
        Some(DiscordCommand::Threads {
            bot_name: Some("coder".to_owned())
        })
    );
    assert_eq!(parse_command("/main"), Some(DiscordCommand::Main));
    assert_eq!(parse_command("/status"), Some(DiscordCommand::Status));
    assert_eq!(parse_command("/help"), Some(DiscordCommand::Help));
    assert_eq!(
        parse_command("/model opus"),
        Some(DiscordCommand::Model {
            arg: "opus".to_owned()
        })
    );
    assert_eq!(
        parse_command("/effort high"),
        Some(DiscordCommand::Effort {
            arg: "high".to_owned()
        })
    );
    assert_eq!(
        parse_command("/mode plan"),
        Some(DiscordCommand::Mode {
            arg: "plan".to_owned()
        })
    );
    assert_eq!(
        parse_command("/memory deploy checklist"),
        Some(DiscordCommand::Memory {
            query: "deploy checklist".to_owned()
        })
    );
    assert_eq!(
        parse_command("/goal Ship v0.4 verify: cargo test"),
        Some(DiscordCommand::Goal {
            arg: "Ship v0.4 verify: cargo test".to_owned()
        })
    );
    assert_eq!(
        parse_command("/loop 10m poll status --forever"),
        Some(DiscordCommand::Loop {
            arg: "10m poll status --forever".to_owned()
        })
    );
    assert_eq!(
        parse_command("/btw quick check"),
        Some(DiscordCommand::Btw {
            question: "quick check".to_owned()
        })
    );
    assert_eq!(
        parse_command("/bg index repo"),
        Some(DiscordCommand::Bg {
            prompt: "index repo".to_owned()
        })
    );
    assert_eq!(
        parse_command("/kanban dispatch"),
        Some(DiscordCommand::Kanban {
            arg: "dispatch".to_owned()
        })
    );
    assert_eq!(
        parse_command("/save md"),
        Some(DiscordCommand::Save {
            arg: "md".to_owned()
        })
    );
    assert_eq!(parse_command("/compact"), None);
    assert_eq!(parse_command("hello"), None);
}

#[test]
fn gateway_intents_and_heartbeat_payload_match_v10_spec() {
    const GUILDS: u64 = 1 << 0;
    const GUILD_MESSAGES: u64 = 1 << 9;
    const DIRECT_MESSAGES: u64 = 1 << 12;
    const MESSAGE_CONTENT: u64 = 1 << 15;
    assert_eq!(
        DISCORD_INTENTS,
        GUILDS | GUILD_MESSAGES | DIRECT_MESSAGES | MESSAGE_CONTENT
    );
    assert_eq!(DISCORD_INTENTS, 37_377);

    assert_eq!(
        build_heartbeat_payload(None),
        json!({ "op": 1, "d": Value::Null })
    );
    assert_eq!(
        build_heartbeat_payload(Some(128)),
        json!({ "op": 1, "d": 128 })
    );
}

#[test]
fn debug_output_redacts_discord_bot_token() {
    let secret = "MTIzNDU2Nzg5MDEyMzQ1Njc4.SECRET_DISCORD_TOKEN_VALUE";
    let cfg = DiscordConfig {
        bot_token_env: "HESPA_DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "hespa".to_owned(),
        push_postfach: true,
    };
    let bridge = DiscordBridge::from_token(
        "ws://127.0.0.1:7420/ws".to_owned(),
        cfg,
        BotToken(secret.to_owned()),
        PathBuf::from("/tmp/hespa-discord-test-media"),
    )
    .expect("DiscordBridge::from_token should succeed in test");

    let rendered_bridge = format!("{bridge:?}");
    assert!(!rendered_bridge.contains("SECRET_DISCORD_TOKEN_VALUE"));
    assert!(!rendered_bridge.contains(secret));
    assert!(rendered_bridge.contains("REDACTED"));

    let rendered_api = format!("{:?}", bridge.api);
    assert!(!rendered_api.contains("SECRET_DISCORD_TOKEN_VALUE"));
    assert!(rendered_api.contains("REDACTED"));
}

#[test]
fn bridge_requires_non_empty_env_token() {
    let cfg = DiscordConfig {
        bot_token_env: "HESPA_TEST_NONEXISTENT_DISCORD_TOKEN_XYZ".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "hespa".to_owned(),
        push_postfach: true,
    };
    let err = DiscordBridge::new("ws://127.0.0.1:7420/ws".to_owned(), cfg);
    assert!(matches!(
        err,
        Err(ChannelError::MissingBotToken { env_var })
            if env_var == "HESPA_TEST_NONEXISTENT_DISCORD_TOKEN_XYZ"
    ));
}

fn test_discord_state(
    cfg: DiscordConfig,
    ws_out_tx: mpsc::Sender<ClientFrame>,
    discord_out_tx: mpsc::Sender<DiscordOutbound>,
) -> (DiscordBridgeState, mpsc::Receiver<DiscordInternal>) {
    let api = DiscordApi::new(BotToken("TEST_DISCORD_TOKEN".to_owned()))
        .expect("DiscordApi should construct in test");
    let (internal_tx, internal_rx) = mpsc::channel(16);
    let state = DiscordBridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-discord-test-media"),
        api,
        ws_out_tx,
        discord_out_tx,
        internal_tx,
    );
    (state, internal_rx)
}

#[tokio::test]
async fn postfach_added_pushes_digest_to_dm_channels_only() {
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(8);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(8);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec![
            "111111111111111111".to_owned(),
            "222222222222222222".to_owned(),
        ],
        allowed_user_ids: Vec::new(),
        default_bot: "hespa".to_owned(),
        push_postfach: true,
    };
    let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
    // Channel kinds already known (inbound messages / earlier lookups): no REST call.
    state
        .channel_is_dm
        .insert("111111111111111111".to_owned(), false);
    state
        .channel_is_dm
        .insert("222222222222222222".to_owned(), true);
    let item: PostfachItem = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "bot_id": Uuid::new_v4(),
        "session_id": null,
        "title": "Nightly build green",
        "summary": "All 48 checks passed.",
        "read": false,
        "created_at": "2026-12-06T00:00:00Z"
    }))
    .expect("PostfachItem JSON should deserialize");

    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item,
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;

    let sent = discord_out_rx
        .try_recv()
        .expect("expected Postfach digest message");
    let DiscordOutbound::InboxDigest { channel_id, text } = sent else {
        panic!("expected InboxDigest outbound");
    };
    assert_eq!(channel_id, "222222222222222222");
    assert!(text.contains("Nightly build green"));
    assert!(text.contains("All 48 checks passed."));
    assert!(discord_out_rx.try_recv().is_err());
}

#[test]
fn postfach_digest_badges_high_and_urgent_priority() {
    let item: PostfachItem = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "bot_id": Uuid::new_v4(),
        "session_id": null,
        "title": "Deploy failed",
        "summary": "",
        "read": false,
        "created_at": "2026-12-06T00:00:00Z"
    }))
    .expect("PostfachItem JSON should deserialize");
    let normal = format_postfach_digest(&item, None, hespa_proto::NotifyPriority::Default);
    assert!(normal.starts_with("**Inbox**"));
    let urgent = format_postfach_digest(&item, Some("ops"), hespa_proto::NotifyPriority::Urgent);
    assert!(urgent.starts_with("**🚨 Urgent · Inbox — @ops**"));
    let high = format_postfach_digest(&item, None, hespa_proto::NotifyPriority::High);
    assert!(high.starts_with("**❗ High · Inbox**"));
}

#[tokio::test]
async fn message_routing_commands_and_assistant_reply_end_to_end() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "hespa".to_owned(),
        push_postfach: false,
    };
    let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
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
        "auth_mode": { "kind": "subscription" },
        "workspace_path": "/tmp/ws",
        "persona": "",
        "permissions": "bypassPermissions",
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

    // Unauthorized guild channel is rejected silently.
    state
        .handle_discord_message(DiscordMessageCreate {
            id: "m0".to_owned(),
            channel_id: "999999999999999999".to_owned(),
            guild_id: Some("guild-unauth".to_owned()),
            author: DiscordAuthor {
                id: "u1".to_owned(),
                username: Some("stranger".to_owned()),
                bot: Some(false),
            },
            content: "@coder hello".to_owned(),
            message_reference: None,
            mentions: Vec::new(),
            referenced_message: None,
            addressed: false,
            attachments: Vec::new(),
        })
        .await;
    assert!(ws_out_rx.try_recv().is_err());
    assert!(discord_out_rx.try_recv().is_err());

    // Authorized channel sends `@coder run tests` -> subscribes & dispatches SendMessage.
    state
        .handle_discord_message(DiscordMessageCreate {
            id: "m1".to_owned(),
            channel_id: "111111111111111111".to_owned(),
            guild_id: None,
            author: DiscordAuthor {
                id: "u2".to_owned(),
                username: Some("alice".to_owned()),
                bot: Some(false),
            },
            content: "@coder run tests".to_owned(),
            message_reference: None,
            mentions: Vec::new(),
            referenced_message: None,
            addressed: false,
            attachments: Vec::new(),
        })
        .await;

    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == main_session_id
    ));
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SendMessage { session_id, text, .. })
            if session_id == main_session_id && text == "run tests"
    ));
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Typing { ref channel_id }) if channel_id == "111111111111111111"
    ));

    // AssistantText reply routes back to originating Discord channel.
    let event: SessionEvent = serde_json::from_value(json!({
        "seq": 1,
        "session_id": main_session_id,
        "ts": "2026-12-06T00:00:01Z",
        "payload": {
            "kind": "assistant_text",
            "text": "All unit tests pass!"
        }
    }))
    .expect("SessionEvent JSON should deserialize");
    state
        .handle_server_frame(ServerFrame::Event { event })
        .await;

    let reply = discord_out_rx
        .try_recv()
        .expect("expected AssistantText reply");
    let DiscordOutbound::Message { channel_id, text } = reply else {
        panic!("expected SendMessage outbound");
    };
    assert_eq!(channel_id, "111111111111111111");
    assert_eq!(text, "All unit tests pass!");

    // `/thread @coder Sprint review` emits CreateThread.
    state
        .handle_discord_message(DiscordMessageCreate {
            id: "m2".to_owned(),
            channel_id: "111111111111111111".to_owned(),
            guild_id: None,
            author: DiscordAuthor {
                id: "u2".to_owned(),
                username: Some("alice".to_owned()),
                bot: Some(false),
            },
            content: "/thread @coder Sprint review".to_owned(),
            message_reference: None,
            mentions: Vec::new(),
            referenced_message: None,
            addressed: false,
            attachments: Vec::new(),
        })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::CreateThread { bot_id: bid, title, worktree: false, .. })
            if bid == bot_id && title == "Sprint review"
    ));

    // `/bots` emits ListBots.
    state
        .handle_discord_message(DiscordMessageCreate {
            id: "m3".to_owned(),
            channel_id: "111111111111111111".to_owned(),
            guild_id: None,
            author: DiscordAuthor {
                id: "u2".to_owned(),
                username: Some("alice".to_owned()),
                bot: Some(false),
            },
            content: "/bots".to_owned(),
            message_reference: None,
            mentions: Vec::new(),
            referenced_message: None,
            addressed: false,
            attachments: Vec::new(),
        })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::ListBots)
    ));

    // push_postfach == false suppresses PostfachAdded delivery.
    let item: PostfachItem = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "bot_id": bot_id,
        "session_id": null,
        "title": "Silent item",
        "summary": "Should not push",
        "read": false,
        "created_at": "2026-12-06T00:00:02Z"
    }))
    .expect("PostfachItem JSON should deserialize");
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item,
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    assert!(discord_out_rx.try_recv().is_err());
}

#[tokio::test]
async fn new_chat_commands_update_bot_recall_memory_and_enforce_allowlist() {
    use hespa_proto::{PermissionMode, ReasoningEffort, RecalledFact};

    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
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

    let mk_msg = |channel_id: &str, content: &str| DiscordMessageCreate {
        id: Uuid::new_v4().to_string(),
        channel_id: channel_id.to_owned(),
        guild_id: Some("guild-1".to_owned()),
        author: DiscordAuthor {
            id: "u2".to_owned(),
            username: Some("alice".to_owned()),
            bot: Some(false),
        },
        content: content.to_owned(),
        message_reference: None,
        mentions: Vec::new(),
        referenced_message: None,
        addressed: false,
        attachments: Vec::new(),
    };

    // Unauthorized channel cannot run new commands.
    state
        .handle_discord_message(mk_msg("999999999999999999", "/model opus"))
        .await;
    state
        .handle_discord_message(mk_msg("999999999999999999", "/effort high"))
        .await;
    state
        .handle_discord_message(mk_msg("999999999999999999", "/mode bypass"))
        .await;
    state
        .handle_discord_message(mk_msg("999999999999999999", "/memory secrets"))
        .await;
    assert!(ws_out_rx.try_recv().is_err());
    assert!(discord_out_rx.try_recv().is_err());

    // `/model sonnet` -> UpdateBot { model: Some(Some("sonnet")) } + BotUpdated confirmation.
    state
        .handle_discord_message(mk_msg("111111111111111111", "/model sonnet"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, spec })
            if bid == bot_id && spec.model == Some(Some("sonnet".to_owned()))
    ));
    let mut updated = bot.clone();
    updated.model = Some("sonnet".to_owned());
    state
        .handle_server_frame(ServerFrame::BotUpdated {
            bot: updated,
            persona_sync: None,
        })
        .await;
    let confirm = discord_out_rx
        .try_recv()
        .expect("expected model confirmation");
    assert!(matches!(
        confirm,
        DiscordOutbound::Message { ref text, .. }
            if text.contains("@coder") && text.contains("sonnet")
    ));

    // `/model default` -> clears model override.
    state
        .handle_discord_message(mk_msg("111111111111111111", "/model default"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, spec })
            if bid == bot_id && spec.model == Some(None)
    ));

    // `/effort max` -> UpdateBot { effort: Some(ReasoningEffort::Max) }.
    state
        .handle_discord_message(mk_msg("111111111111111111", "/effort max"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, spec })
            if bid == bot_id && spec.effort == Some(ReasoningEffort::Max)
    ));

    // `/mode bypass` -> UpdateBot { permissions: Some(PermissionMode::BypassPermissions) }.
    state
        .handle_discord_message(mk_msg("111111111111111111", "/mode bypass"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::UpdateBot { bot_id: bid, spec })
            if bid == bot_id && spec.permissions == Some(PermissionMode::BypassPermissions)
    ));

    // Invalid mode returns crisp usage hint without sending a WS frame.
    state
        .handle_discord_message(mk_msg("111111111111111111", "/mode invalid"))
        .await;
    assert!(ws_out_rx.try_recv().is_err());
    let usage = discord_out_rx.try_recv().expect("expected usage hint");
    assert!(matches!(
        usage,
        DiscordOutbound::Message { ref text, .. } if text.contains("Usage: /mode")
    ));

    // `/memory @coder release` scopes RecallMemory to bot_id and formats active facts cleanly.
    state
        .handle_discord_message(mk_msg("111111111111111111", "/memory @coder release"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RecallMemory { query, bot_id: Some(bid), as_of: None, .. })
            if query == "release" && bid == bot_id
    ));

    let hit: RecalledFact = serde_json::from_value(json!({
        "fact": {
            "id": Uuid::new_v4(),
            "bot_id": bot_id,
            "subject": "hespa",
            "predicate": "version",
            "object": "0.3.0",
            "valid_from": "2026-12-06T00:00:00Z",
            "valid_until": null,
            "observed_at": "2026-12-06T00:00:00Z",
            "source_session_id": null,
            "source_seq": null,
            "epistemic": "confirmed",
            "base_salience": 1.0,
            "access_count": 2,
            "superseded_by": null,
            "invalidation_reason": null
        },
        "score": 0.95,
        "activation": 1.4,
        "hop_distance": 0
    }))
    .expect("RecalledFact JSON should deserialize");
    state
        .handle_server_frame(ServerFrame::MemoryRecalled {
            query: "release".to_owned(),
            hits: vec![hit],
        })
        .await;
    let mem_reply = discord_out_rx
        .try_recv()
        .expect("expected memory recall reply");
    assert!(matches!(
        mem_reply,
        DiscordOutbound::Message { ref text, .. }
            if text.contains("hespa") && text.contains("0.3.0") && text.contains("confirmed")
    ));

    // `/help` lists the new commands concisely.
    state
        .handle_discord_message(mk_msg("111111111111111111", "/help"))
        .await;
    let help = discord_out_rx.try_recv().expect("expected help reply");
    assert!(matches!(
        help,
        DiscordOutbound::Message { ref text, .. }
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

#[test]
fn discord_multipart_payload_encodes_payload_json_and_indexed_files() {
    let files = vec![
        (
            "summary.md".to_owned(),
            "text/markdown".to_owned(),
            b"# Report".to_vec(),
        ),
        (
            "data.json".to_owned(),
            "application/json".to_owned(),
            b"{}".to_vec(),
        ),
    ];
    let (ct, body) = build_discord_multipart_payload(Some("Attached exports"), &files);
    assert!(ct.starts_with("multipart/form-data; boundary="));
    let rendered = String::from_utf8(body).expect("multipart payload should be UTF-8");
    assert!(rendered.contains("name=\"payload_json\""));
    assert!(rendered.contains("Attached exports"));
    assert!(rendered.contains("name=\"files[0]\"; filename=\"summary.md\""));
    assert!(rendered.contains("name=\"files[1]\"; filename=\"data.json\""));
}

#[tokio::test]
async fn v5_power_commands_deliverables_and_save_upload_work_end_to_end() {
    use hespa_proto::{
        DeliverableKind, ExportFormat, GoalActionKind, HandoffTarget, KanbanTask, LoopActionKind,
        SessionGoal, SessionLoop,
    };

    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(32);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(32);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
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

    let mk_msg = |content: &str| DiscordMessageCreate {
        id: Uuid::new_v4().to_string(),
        channel_id: "111111111111111111".to_owned(),
        guild_id: None,
        author: DiscordAuthor {
            id: "u2".to_owned(),
            username: Some("alice".to_owned()),
            bot: Some(false),
        },
        content: content.to_owned(),
        message_reference: None,
        mentions: Vec::new(),
        referenced_message: None,
        addressed: false,
        attachments: Vec::new(),
    };

    // 1. `/goal` with inline contract clauses.
    state
        .handle_discord_message(mk_msg(
            "/goal Harden auth constraints: no unsafe boundaries: keep proto",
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
                && objective == "Harden auth"
                && contract.constraints.as_deref() == Some("no unsafe")
                && contract.boundaries.as_deref() == Some("keep proto")
    ));
    let goal: SessionGoal = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "session_id": main_session_id,
        "objective": "Harden auth",
        "contract": { "constraints": "no unsafe", "boundaries": "keep proto" },
        "subgoals": [],
        "quality_gates": [],
        "max_turns": 20,
        "turns_used": 0,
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
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. })
            if text.contains("**Goal [active]**") && text.contains("Harden auth")
    ));

    state
        .handle_discord_message(mk_msg("/goal gate clear"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::GoalAction { session_id, action: GoalActionKind::ClearGates })
            if session_id == main_session_id
    ));

    // 2. `/loop` + `/loop pause`.
    state
        .handle_discord_message(mk_msg("/loop Watch deploy --forever"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SetLoop { session_id, prompt, interval_secs: None, max_ticks: 0 })
            if session_id == main_session_id && prompt == "Watch deploy"
    ));
    let lp: SessionLoop = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "session_id": main_session_id,
        "prompt": "Watch deploy",
        "interval_secs": null,
        "current_delay_secs": 60,
        "max_ticks": 0,
        "ticks_fired": 1,
        "next_run_at": "2026-12-06T00:01:00Z",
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
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. })
            if text.contains("**Loop [active]**") && text.contains("self-paced")
    ));

    state.handle_discord_message(mk_msg("/loop pause")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::LoopAction { session_id, action: LoopActionKind::Pause })
            if session_id == main_session_id
    ));

    // 3. `/btw` + `/bg` + `/kanban` + `/save`.
    state
        .handle_discord_message(mk_msg("/btw Summarize diff"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::AskBtw { session_id, question })
            if session_id == main_session_id && question == "Summarize diff"
    ));
    state
        .handle_server_frame(ServerFrame::BtwReply {
            session_id: main_session_id,
            question: "Summarize diff".to_owned(),
            answer: "Two files changed.".to_owned(),
            error: None,
        })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. })
            if text.contains("**BTW:**") && text.contains("Two files changed.")
    ));

    state
        .handle_discord_message(mk_msg("/bg Run nightly suite"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RunBackground { bot_id: bid, prompt, .. })
            if bid == bot_id && prompt == "Run nightly suite"
    ));

    state
        .handle_discord_message(mk_msg("/kanban create Ship deliverables"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::CreateKanbanTask { title, .. }) if title == "Ship deliverables"
    ));
    let task: KanbanTask = serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "board": "default",
        "title": "Ship deliverables",
        "body": "",
        "status": "ready",
        "assignee_bot_id": null,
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
        .handle_server_frame(ServerFrame::KanbanTaskUpdated { task })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. })
            if text.contains("Ship deliverables") && text.contains("ready")
    ));

    state.handle_discord_message(mk_msg("/save html")).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::ExportSession {
            session_id,
            format: ExportFormat::Html,
            redact_secrets: true,
        }) if session_id == main_session_id
    ));
    state
        .handle_server_frame(ServerFrame::SessionExported {
            session_id: main_session_id,
            format: ExportFormat::Html,
            filename: "chat.html".to_owned(),
            content: "<html>ok</html>".to_owned(),
            redacted_count: 1,
        })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::File {
            ref filename,
            ref mime_type,
            ref bytes,
            content: Some(ref cap),
            ..
        }) if filename == "chat.html"
            && mime_type.starts_with("text/html")
            && bytes == b"<html>ok</html>"
            && cap.contains("1 secret redacted")
    ));

    // Deliverables event enqueues multipart upload batch.
    let deliv_ev: SessionEvent = serde_json::from_value(json!({
        "seq": 20,
        "session_id": main_session_id,
        "ts": "2026-12-06T00:02:00Z",
        "payload": {
            "kind": "deliverables",
            "files": [{
                "id": "d2",
                "path": "/tmp/report.pdf",
                "filename": "report.pdf",
                "kind": "document",
                "mime_type": "application/pdf",
                "size_bytes": 2048
            }]
        }
    }))
    .expect("Deliverables event should deserialize");
    state
        .handle_server_frame(ServerFrame::Event { event: deliv_ev })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Deliverables { ref files, .. })
            if files.len() == 1 && files[0].kind == DeliverableKind::Document
    ));

    state
        .handle_server_frame(ServerFrame::HandoffResult {
            session_id: main_session_id,
            target: HandoffTarget::Discord,
            ok: true,
            detail: "posted".to_owned(),
        })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. })
            if text.contains("Handoff to discord succeeded")
    ));
}

#[tokio::test]
async fn inbound_discord_attachments_parse_enforce_size_cap_and_dispatch() {
    // 1. Gateway MESSAGE_CREATE with PDF + image attachments and empty content parses cleanly.
    let frame = json!({
        "op": 0,
        "s": 77,
        "t": "MESSAGE_CREATE",
        "d": {
            "id": "999111",
            "channel_id": "111111111111111111",
            "author": { "id": "555", "username": "alice", "bot": false },
            "content": "",
            "attachments": [
                {
                    "id": "att_1",
                    "filename": "design.pdf",
                    "url": "https://cdn.discordapp.com/attachments/1/2/design.pdf",
                    "content_type": "application/pdf",
                    "size": 24576
                },
                {
                    "id": "att_2",
                    "filename": "notes.csv",
                    "url": "https://cdn.discordapp.com/attachments/1/2/notes.csv",
                    "content_type": "text/csv",
                    "size": 512
                }
            ]
        }
    })
    .to_string();

    let msg = parse_gateway_message_create(&frame, Some("888"))
        .expect("MESSAGE_CREATE with attachments should parse");
    assert!(msg.content.is_empty());
    assert_eq!(msg.attachments.len(), 2);
    assert_eq!(msg.attachments[0].filename, "design.pdf");
    assert_eq!(msg.attachments[1].filename, "notes.csv");

    // 2. Oversized attachment (> 50 MiB) produces a skip notice without downloading.
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (mut state, mut internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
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

    state
        .handle_discord_message(DiscordMessageCreate {
            id: "m_huge".to_owned(),
            channel_id: "111111111111111111".to_owned(),
            guild_id: None,
            author: DiscordAuthor {
                id: "u2".to_owned(),
                username: Some("alice".to_owned()),
                bot: Some(false),
            },
            content: String::new(),
            message_reference: None,
            mentions: Vec::new(),
            referenced_message: None,
            addressed: false,
            attachments: vec![DiscordAttachment {
                id: "att_big".to_owned(),
                filename: "video.mp4".to_owned(),
                url: "https://cdn.discordapp.com/attachments/1/2/video.mp4".to_owned(),
                content_type: Some("video/mp4".to_owned()),
                size: 60 * 1024 * 1024,
            }],
        })
        .await;

    let notice = tokio::time::timeout(Duration::from_secs(2), internal_rx.recv())
        .await
        .ok()
        .flatten()
        .expect("expected ReplyNotice for oversized attachment");
    state.handle_internal_event(notice).await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. })
            if text.contains("Skipped `video.mp4`")
    ));

    // 3. Dispatched Attachment::File + Attachment::Image with empty text forwards via SendMessage.
    let pdf_att = Attachment::from_path("/tmp/dc-1/design.pdf", 24576);
    let img_att = Attachment::from_path("/tmp/dc-2/shot.png", 1024);
    state
        .handle_internal_event(DiscordInternal::DispatchMessage {
            channel_id: "111111111111111111".to_owned(),
            target_bot: "coder".to_owned(),
            text: String::new(),
            attachments: vec![pdf_att.clone(), img_att.clone()],
        })
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == main_session_id
    ));
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SendMessage { session_id, text, attachments, .. })
            if session_id == main_session_id
                && text.is_empty()
                && attachments == vec![pdf_att, img_att]
    ));
}

#[tokio::test]
async fn discord_interactive_permissions_and_interaction_create_roundtrip() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
    state.handle_ws_event(WsBridgeEvent::Connected).await;
    // The bridge asks for the chats stored with sessions (daemon restarts).
    assert!(matches!(
        ws_out_rx.try_recv(),
        Ok(ClientFrame::ListChannelChats { .. })
    ));

    let session_id = Uuid::new_v4();
    state
        .session_origin_channel
        .insert(session_id, "111111111111111111".to_owned());

    // PermissionRequest emits Discord ActionRow Buttons.
    let event: SessionEvent = serde_json::from_value(json!({
        "seq": 2,
        "session_id": session_id,
        "ts": "2026-12-06T00:00:02Z",
        "payload": {
            "kind": "permission_request",
            "request_id": "req-42",
            "tool_use_id": "tu-1",
            "tool_name": "Bash",
            "description": "Run cargo test",
            "input": { "command": "cargo test" },
            "suggestions": [{
                "type": "addRules",
                "rules": [{ "toolName": "Bash", "ruleContent": "cargo test:*" }],
                "behavior": "allow",
                "destination": "localSettings"
            }]
        }
    }))
    .expect("PermissionRequest should deserialize");
    state
        .handle_server_frame(ServerFrame::Event { event })
        .await;

    let out = discord_out_rx
        .try_recv()
        .expect("expected PermissionPrompt outbound");
    let DiscordOutbound::PermissionPrompt {
        channel_id,
        text,
        components,
        ..
    } = out
    else {
        panic!("expected PermissionPrompt");
    };
    assert_eq!(channel_id, "111111111111111111");
    assert!(text.contains("Bash"));
    let buttons = components[0]["components"]
        .as_array()
        .expect("ActionRow should contain buttons");
    assert_eq!(buttons.len(), 3);
    assert_eq!(buttons[1]["label"], "Always allow Bash(cargo test:*)");
    let allow_custom_id = buttons[0]["custom_id"]
        .as_str()
        .expect("Allow button custom_id")
        .to_owned();

    // INTERACTION_CREATE (type 3) sends RespondPermission and updates message removing buttons.
    let raw_interaction = json!({
        "op": 0,
        "s": 9,
        "t": "INTERACTION_CREATE",
        "d": {
            "id": "int-1",
            "token": "tok-1",
            "type": 3,
            "channel_id": "111111111111111111",
            "data": {
                "custom_id": allow_custom_id,
                "component_type": 2
            },
            "message": {
                "id": "msg-1",
                "content": text
            }
        }
    })
    .to_string();
    let interaction = parse_gateway_interaction_create(&raw_interaction)
        .expect("INTERACTION_CREATE should parse");
    state.handle_interaction(interaction).await;

    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RespondPermission {
            session_id: sid,
            ref request_id,
            behavior: PermissionBehavior::AllowOnce
        }) if sid == session_id && request_id == "req-42"
    ));
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::InteractionUpdate {
            ref interaction_id,
            ref content,
            ..
        }) if interaction_id == "int-1" && content.contains("Allowed once")
    ));
}

#[test]
fn discord_gateway_resume_payload_and_fatal_close_codes() {
    let resume = build_resume_payload("tok_secret", "sess_abc", 77);
    assert_eq!(resume["op"], 6);
    assert_eq!(resume["d"]["token"], "tok_secret");
    assert_eq!(resume["d"]["session_id"], "sess_abc");
    assert_eq!(resume["d"]["seq"], 77);

    assert_eq!(
        normalize_gateway_url("wss://gateway-us-east1-b.discord.gg"),
        "wss://gateway-us-east1-b.discord.gg/?v=10&encoding=json"
    );
    assert_eq!(
        normalize_gateway_url("wss://gateway.discord.gg/?v=10&encoding=json"),
        "wss://gateway.discord.gg/?v=10&encoding=json"
    );

    for fatal in [4004, 4010, 4011, 4012, 4013, 4014] {
        assert!(
            is_fatal_gateway_close_code(fatal),
            "expected {fatal} to be fatal"
        );
    }
    for transient in [1000, 1001, 1006, 4000, 4007, 4009] {
        assert!(
            !is_fatal_gateway_close_code(transient),
            "expected {transient} to be non-fatal"
        );
    }
}

#[tokio::test]
async fn discord_replay_delivers_missed_replies_and_stop_and_errors() {
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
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
        "last_seq": 2,
        "created_at": "2026-12-06T00:00:00Z",
        "updated_at": "2026-12-06T00:00:00Z"
    }))
    .expect("Session JSON");
    state
        .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
        .await;
    state.bots_loaded = true;
    state
        .session_origin_channel
        .insert(sid, "111111111111111111".to_owned());
    state.session_last_seq.insert(sid, 2);

    // Replay with seq 2 (already seen) and seq 3 (missed AssistantText) -> only seq 3 delivered.
    let old_ev: SessionEvent = serde_json::from_value(json!({
        "seq": 2,
        "session_id": sid,
        "ts": "2026-12-06T00:00:01Z",
        "payload": { "kind": "assistant_text", "text": "old message" }
    }))
    .expect("old event");
    let missed_ev: SessionEvent = serde_json::from_value(json!({
        "seq": 3,
        "session_id": sid,
        "ts": "2026-12-06T00:00:02Z",
        "payload": { "kind": "assistant_text", "text": "missed reply during reconnect" }
    }))
    .expect("missed event");
    state
        .handle_server_frame(ServerFrame::Replay {
            session_id: sid,
            events: vec![old_ev, missed_ev],
            pending_permissions: Vec::new(),
            window: None,
        })
        .await;

    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. })
            if text == "missed reply during reconnect"
    ));
    assert!(discord_out_rx.try_recv().is_err());

    // `/stop` sends Interrupt.
    assert_eq!(
        parse_command("/stop"),
        Some(DiscordCommand::Stop { target_bot: None })
    );
    assert_eq!(
        parse_command("/cancel @coder"),
        Some(DiscordCommand::Stop {
            target_bot: Some("coder".to_owned())
        })
    );
    state
        .handle_command(
            "111111111111111111",
            DiscordCommand::Stop { target_bot: None },
        )
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Interrupt { session_id }) if session_id == sid
    ));
    let _ = discord_out_rx.try_recv();

    // ServerFrame::Error surfaces back to last requesting channel.
    state
        .handle_server_frame(ServerFrame::Error {
            code: "not_found".to_owned(),
            message: "Session disappeared".to_owned(),
        })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. })
            if text.contains("not_found") && text.contains("Session disappeared")
    ));
}

#[tokio::test]
async fn discord_api_retries_http_429_multiple_times() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock discord server");
    let addr = listener.local_addr().expect("local addr");

    let server = tokio::spawn(async move {
        for attempt in 0..3usize {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let (status_line, body) = if attempt < 2 {
                ("HTTP/1.1 429 Too Many Requests", r#"{"retry_after":0.05}"#)
            } else {
                ("HTTP/1.1 200 OK", r#"{"id":"msg_1"}"#)
            };
            let resp = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        }
    });

    let api =
        DiscordApi::with_base_url(BotToken("test-token".to_owned()), format!("http://{addr}"))
            .expect("api");
    api.send_message("111", "hello after rate limits")
        .await
        .expect("should succeed on 3rd attempt");
    server.await.expect("server task");
}

#[tokio::test]
async fn discord_dm_pairing_stays_fail_closed_until_approved_and_adds_live_allowlist() {
    let cfg = DiscordConfig {
        bot_token_env: "HESPA_DC_TEST".to_owned(),
        allowed_channel_ids: vec![],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let api = DiscordApi::new(BotToken("test-token".to_owned())).expect("api");
    let mut state = DiscordBridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-dc-test"),
        api,
        ws_out_tx,
        discord_out_tx,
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

    let dm = DiscordMessageCreate {
        id: "m-dm-1".to_owned(),
        channel_id: "DM_999".to_owned(),
        guild_id: None,
        author: DiscordAuthor {
            id: "u99".to_owned(),
            username: Some("bob".to_owned()),
            bot: Some(false),
        },
        content: "check status".to_owned(),
        message_reference: None,
        mentions: Vec::new(),
        referenced_message: None,
        addressed: false,
        attachments: Vec::new(),
    };

    state.handle_discord_message(dm.clone()).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Discord,
            ref external_id,
            ref display_name,
        }) if external_id == "DM_999" && display_name == "@bob"
    ));
    assert!(ws_out_rx.try_recv().is_err());

    let code_entry: hespa_proto::ChannelPairingCode = serde_json::from_value(json!({
        "code": "DC778899",
        "channel": "discord",
        "external_id": "DM_999",
        "display_name": "@bob",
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
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref channel_id, ref text })
            if channel_id == "DM_999" && text.contains("hespa pairing approve discord DC778899")
    ));

    state
        .handle_server_frame(ServerFrame::PairingResolved {
            code: "DC778899".to_owned(),
            approved: true,
            channel: ChannelKind::Discord,
            external_id: "DM_999".to_owned(),
            persisted: true,
            persist_error: None,
        })
        .await;
    assert!(
        state
            .config
            .allowed_channel_ids
            .iter()
            .any(|c| c == "DM_999")
    );
    let _ = discord_out_rx.try_recv();

    state.handle_discord_message(dm).await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::Subscribe { session_id, .. }) if session_id == sid
    ));
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::SendMessage { session_id, ref text, .. })
            if session_id == sid && text == "check status"
    ));
}

#[tokio::test]
async fn discord_sends_task_lines_but_never_subagent_steps() {
    let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111111111111111111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
    let sid = Uuid::new_v4();
    state
        .session_origin_channel
        .insert(sid, "111111111111111111".to_owned());

    for event in crate::common::subagent_task_test_events(sid) {
        state
            .handle_server_frame(ServerFrame::Event { event })
            .await;
    }
    let mut sent = Vec::new();
    while let Ok(out) = discord_out_rx.try_recv() {
        match out {
            DiscordOutbound::Message { channel_id, text } => {
                assert_eq!(channel_id, "111111111111111111");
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
async fn discord_bridge_drops_resolved_prompts_and_surfaces_dead_letters() {
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec!["111".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
    let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let api = DiscordApi::new(BotToken("test-token".to_owned())).expect("api");
    let mut state = DiscordBridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-dc-test"),
        api,
        ws_out_tx,
        discord_out_tx,
        internal_tx,
    );
    let sid = Uuid::new_v4();
    state.session_origin_channel.insert(sid, "111".to_owned());
    let (request, decision) = perm_events(sid);

    state
        .handle_server_frame(ServerFrame::Event { event: request })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::PermissionPrompt { ref request_id, .. }) if request_id == "req-5"
    ));
    state
        .handle_server_frame(ServerFrame::Event { event: decision })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::DropPermissionPrompt { ref request_id }) if request_id == "req-5"
    ));
    state
        .handle_internal_event(DiscordInternal::PermissionMessageSent {
            request_id: "req-5".to_owned(),
            channel_id: "111".to_owned(),
            message_id: "m1".to_owned(),
            prompt_text: "Allow Bash?".to_owned(),
        })
        .await;
    assert!(matches!(
        discord_out_rx.try_recv().ok(),
        Some(DiscordOutbound::ClearPermissionButtons { ref message_id, content: Some(ref c), .. })
            if message_id == "m1" && c.contains("Denied")
    ));

    state
        .handle_internal_event(DiscordInternal::DeadLetter(dead_letter_for("111")))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::ReportOutboundDeadLetter { channel: ChannelKind::Discord, ref target, ref bot, .. })
            if target == "111" && bot.as_deref() == Some("coder")
    ));
}

fn dc_prompt_state() -> (
    DiscordBridgeState,
    mpsc::Receiver<ClientFrame>,
    mpsc::Receiver<DiscordOutbound>,
    Uuid,
) {
    let cfg = DiscordConfig {
        bot_token_env: "HESPA_DC_TEST".to_owned(),
        allowed_channel_ids: vec!["111".to_owned(), "222".to_owned()],
        allowed_user_ids: vec!["u-ok".to_owned()],
        default_bot: "coder".to_owned(),
        push_postfach: false,
    };
    let (ws_out_tx, ws_out_rx) = mpsc::channel(64);
    let (discord_out_tx, discord_out_rx) = mpsc::channel(64);
    let (internal_tx, _internal_rx) = mpsc::channel(64);
    let api = DiscordApi::new(BotToken("test-token".to_owned())).expect("api");
    let mut state = DiscordBridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-dc-test"),
        api,
        ws_out_tx,
        discord_out_tx,
        internal_tx,
    );
    let sid = Uuid::new_v4();
    state.session_origin_channel.insert(sid, "111".to_owned());
    (state, ws_out_rx, discord_out_rx, sid)
}

fn dc_msg(
    channel_id: &str,
    user: &str,
    content: &str,
    reply_to: Option<&str>,
) -> DiscordMessageCreate {
    DiscordMessageCreate {
        id: format!("m-{content}"),
        channel_id: channel_id.to_owned(),
        guild_id: Some("guild".to_owned()),
        author: DiscordAuthor {
            id: user.to_owned(),
            username: None,
            bot: Some(false),
        },
        content: content.to_owned(),
        message_reference: reply_to.map(|id| DiscordMessageReference {
            message_id: Some(id.to_owned()),
        }),
        mentions: Vec::new(),
        referenced_message: None,
        addressed: false,
        attachments: Vec::new(),
    }
}

fn dc_press(user: &str, custom_id: &str, message_id: &str) -> DiscordInteractionCreate {
    DiscordInteractionCreate {
        id: format!("int-{custom_id}"),
        token: "tok".to_owned(),
        kind: 3,
        channel_id: Some("111".to_owned()),
        guild_id: Some("guild".to_owned()),
        member: Some(DiscordInteractionMember {
            user: Some(DiscordAuthor {
                id: user.to_owned(),
                username: None,
                bot: Some(false),
            }),
        }),
        user: None,
        data: Some(DiscordInteractionData {
            custom_id: Some(custom_id.to_owned()),
            component_type: Some(2),
        }),
        message: Some(DiscordInteractionMessage {
            id: message_id.to_owned(),
            content: None,
        }),
    }
}

/// Sends a prompt event and confirms its delivery; returns the text and components.
async fn dc_post_prompt(
    state: &mut DiscordBridgeState,
    out_rx: &mut mpsc::Receiver<DiscordOutbound>,
    event: SessionEvent,
    message_id: &str,
) -> (String, Value) {
    state
        .handle_server_frame(ServerFrame::Event { event })
        .await;
    let Some(DiscordOutbound::PermissionPrompt {
        channel_id,
        request_id,
        text,
        components,
    }) = out_rx.try_recv().ok()
    else {
        panic!("expected a prompt with components");
    };
    assert_eq!(channel_id, "111");
    state
        .handle_internal_event(DiscordInternal::PermissionMessageSent {
            request_id,
            channel_id,
            message_id: message_id.to_owned(),
            prompt_text: text.clone(),
        })
        .await;
    (text, components)
}

fn custom_ids(components: &Value) -> Vec<String> {
    components
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|row| row["components"].as_array().cloned().unwrap_or_default())
        .filter_map(|b| b["custom_id"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn discord_questions_buttons_text_and_sender_allowlist() {
    use crate::interactive::fixtures;
    let (mut state, mut ws_out_rx, mut out_rx, sid) = dc_prompt_state();

    let (text, components) = dc_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::ask_event(sid, 1, "req-q"),
        "msg-q",
    )
    .await;
    assert!(text.starts_with("**The agent has questions**"));
    assert!(text.contains("```\n1: 2\n2: 1,3"));
    let ids = custom_ids(&components);
    assert_eq!(ids.len(), 2);
    assert!(
        ids.iter()
            .all(|id| id.len() <= DISCORD_CUSTOM_ID_MAX_CHARS && id.starts_with("hq:"))
    );
    assert_eq!(components[0]["components"][0]["label"], "Q1: Red");

    // A member outside allowed_user_ids can neither press nor answer by text.
    state
        .handle_interaction(dc_press("u-bad", &ids[0], "msg-q"))
        .await;
    state
        .handle_discord_message(dc_msg("111", "u-bad", "1: 1", None))
        .await;
    assert!(out_rx.try_recv().is_err());
    assert!(ws_out_rx.try_recv().is_err());

    // Another channel's chat is not swallowed.
    assert!(!state.try_answer_prompt("222", None, "hello").await);

    // Button for question 1 -> interaction update with progress, no daemon frame.
    state
        .handle_interaction(dc_press("u-ok", &ids[0], "msg-q"))
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::InteractionUpdate { ref content, components: Some(ref c), .. })
            if content.contains("1. Color: Red") && c.as_array().is_some_and(Vec::is_empty)
    ));
    assert!(ws_out_rx.try_recv().is_err());

    // Text reply (Discord reply to the prompt) finishes it.
    state
        .handle_discord_message(dc_msg("111", "u-ok", "2: Ham, Olives", Some("msg-q")))
        .await;
    let Some(ClientFrame::AnswerQuestion {
        answers,
        request_id,
        ..
    }) = ws_out_rx.try_recv().ok()
    else {
        panic!("expected AnswerQuestion");
    };
    assert_eq!(request_id, "req-q");
    assert_eq!(answers["Which color?"], "Red");
    assert_eq!(answers["Which toppings?"], "Ham, Olives");
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::ClearPermissionButtons { ref message_id, content: Some(ref c), .. })
            if message_id == "msg-q" && c.contains("**Answered:**")
    ));
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. }) if text == "Answer sent."
    ));
    // The daemon's decision for it does not touch the message again.
    state
        .handle_server_frame(ServerFrame::Event {
            event: fixtures::decision_event(sid, 2, "req-q"),
        })
        .await;
    assert!(out_rx.try_recv().is_err());
    assert!(!state.try_answer_prompt("111", None, "thanks").await);
}

#[tokio::test]
async fn discord_plan_review_cancel_and_always() {
    use crate::interactive::fixtures;
    let (mut state, mut ws_out_rx, mut out_rx, sid) = dc_prompt_state();

    let (_, components) = dc_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::plan_event(sid, 1, "req-p"),
        "msg-p",
    )
    .await;
    let labels: Vec<&str> = components[0]["components"]
        .as_array()
        .expect("buttons")
        .iter()
        .filter_map(|b| b["label"].as_str())
        .collect();
    assert_eq!(
        labels,
        [
            "Approve & auto-accept edits",
            "Approve, review edits manually",
            "Keep planning"
        ]
    );
    let ids = custom_ids(&components);
    state
        .handle_interaction(dc_press("u-ok", &ids[2], "msg-p"))
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::InteractionUpdate { ref content, components: Some(_), .. })
            if content.contains("**Keep planning:**")
    ));
    state
        .handle_discord_message(dc_msg("111", "u-ok", "Split step 2", None))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::Reject { reason: Some(ref r) }, .. })
            if request_id == "req-p" && r == "Split step 2"
    ));
    while out_rx.try_recv().is_ok() {}

    // Approve, review manually -> AllowOnce, buttons removed in the interaction update.
    let (_, components) = dc_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::plan_event(sid, 2, "req-p2"),
        "msg-p2",
    )
    .await;
    let ids = custom_ids(&components);
    state
        .handle_interaction(dc_press("u-ok", &ids[1], "msg-p2"))
        .await;
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::RespondPermission {
            behavior: PermissionBehavior::AllowOnce,
            ..
        })
    ));
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::InteractionUpdate { ref content, components: None, .. })
            if content.contains("edits are reviewed manually")
    ));

    // Withdrawn: message edited with a note, buttons removed.
    let _ = dc_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::ask_event(sid, 3, "req-c"),
        "msg-c",
    )
    .await;
    state
        .handle_server_frame(ServerFrame::Event {
            event: fixtures::cancelled_event(sid, 4, "req-c"),
        })
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::ClearPermissionButtons { ref message_id, content: Some(ref c), .. })
            if message_id == "msg-c" && c.ends_with("Withdrawn (interrupted).")
    ));
    assert!(!state.try_answer_prompt("111", None, "1: 1").await);

    // Always only with suggestions.
    let (_, components) = dc_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::bash_event(sid, 5, "req-a", false),
        "msg-a",
    )
    .await;
    assert_eq!(custom_ids(&components).len(), 2);
    let (_, components) = dc_post_prompt(
        &mut state,
        &mut out_rx,
        fixtures::bash_event(sid, 6, "req-b", true),
        "msg-b",
    )
    .await;
    assert_eq!(
        components[0]["components"][1]["label"],
        "Always allow Bash(npm test:*)"
    );
    state
        .handle_server_frame(ServerFrame::Event {
            event: fixtures::decision_event(sid, 7, "req-b"),
        })
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::ClearPermissionButtons { ref message_id, content: Some(ref c), .. })
            if message_id == "msg-b" && c.ends_with("**Decision:** Allowed once")
    ));
}

#[tokio::test]
async fn discord_needs_lists_with_buttons_and_acts() {
    use hespa_proto::NeedsYouAction;

    assert_eq!(
        parse_command("/needs ack inbox:3333"),
        Some(DiscordCommand::Needs {
            arg: "ack inbox:3333".to_owned()
        })
    );
    let (mut state, mut ws_out_rx, mut out_rx, _sid) = dc_prompt_state();
    state.connected = true;
    state
        .handle_discord_message(dc_msg("111", "u-ok", "/needs", None))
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
    let Some(DiscordOutbound::MessageWithComponents {
        channel_id,
        text,
        components,
    }) = out_rx.try_recv().ok()
    else {
        panic!("expected the /needs list with buttons");
    };
    assert_eq!(channel_id, "111");
    assert!(text.contains("`perm:11111111`"));
    let ids = custom_ids(&components);
    assert_eq!(ids.len(), 5);
    assert!(
        ids.iter()
            .all(|id| id.len() <= DISCORD_CUSTOM_ID_MAX_CHARS && id.starts_with("ny:"))
    );
    assert_eq!(components[0]["components"][0]["label"], "1 Allow");

    // A member outside allowed_user_ids cannot press.
    state
        .handle_interaction(dc_press("u-bad", &ids[0], "msg-n"))
        .await;
    assert!(ws_out_rx.try_recv().is_err());

    state
        .handle_interaction(dc_press("u-ok", &ids[0], "msg-n"))
        .await;
    let perm_id = snapshot.items[0].id.clone();
    assert!(matches!(
        ws_out_rx.try_recv().ok(),
        Some(ClientFrame::NeedsYouAct { ref item_id, action: NeedsYouAction::Allow, .. })
            if *item_id == perm_id
    ));
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::InteractionEphemeral { ref content, .. }) if content.starts_with("Allow")
    ));
    state
        .handle_server_frame(ServerFrame::NeedsYouActed {
            item_id: perm_id,
            host: None,
            detail: "Allowed.".to_owned(),
        })
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref channel_id, ref text })
            if channel_id == "111" && text.ends_with("Allowed.")
    ));

    state
        .handle_discord_message(dc_msg("111", "u-ok", "/needs bogus", None))
        .await;
    assert!(matches!(
        out_rx.try_recv().ok(),
        Some(DiscordOutbound::Message { ref text, .. }) if text.starts_with("Usage: /needs")
    ));
}

fn dc_route_state(
    allowed: &[&str],
    push_postfach: bool,
) -> (
    DiscordBridgeState,
    mpsc::Receiver<ClientFrame>,
    mpsc::Receiver<DiscordOutbound>,
) {
    let (ws_out_tx, ws_out_rx) = mpsc::channel(64);
    let (discord_out_tx, discord_out_rx) = mpsc::channel(64);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: allowed.iter().map(|c| (*c).to_owned()).collect(),
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach,
    };
    let (state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
    (state, ws_out_rx, discord_out_rx)
}

fn dc_text(
    channel_id: &str,
    guild: Option<&str>,
    author: &str,
    text: &str,
) -> DiscordMessageCreate {
    DiscordMessageCreate {
        id: format!("m-{author}"),
        channel_id: channel_id.to_owned(),
        guild_id: guild.map(str::to_owned),
        author: DiscordAuthor {
            id: author.to_owned(),
            username: Some(author.to_owned()),
            bot: Some(false),
        },
        content: text.to_owned(),
        message_reference: None,
        mentions: Vec::new(),
        referenced_message: None,
        addressed: false,
        attachments: Vec::new(),
    }
}

fn dc_next_sent_session(ws_out_rx: &mut mpsc::Receiver<ClientFrame>) -> Option<Uuid> {
    while let Ok(frame) = ws_out_rx.try_recv() {
        if let ClientFrame::SendMessage { session_id, .. } = frame {
            return Some(session_id);
        }
    }
    None
}

fn dc_digests(discord_out_rx: &mut mpsc::Receiver<DiscordOutbound>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Ok(item) = discord_out_rx.try_recv() {
        if let DiscordOutbound::InboxDigest { channel_id, text } = item {
            out.push((channel_id, text));
        }
    }
    out
}

#[tokio::test]
async fn discord_routes_pick_bot_per_channel_user_and_pin_sessions() {
    use crate::common::route_fixtures::{bot, route, session};
    let dc = ChannelKind::Discord;
    let (state, mut ws_out_rx, _out_rx) = dc_route_state(&["100", "200"], false);
    let mut state = state.with_routes(vec![
        route(
            dc,
            "100",
            None,
            Some("research"),
            Some("weekly report"),
            false,
        ),
        route(dc, "100", Some("u7"), Some("ops"), Some("main"), false),
        // Routing is under test here, not mention gating.
        ChannelRoute {
            require_mention: Some(false),
            ..route(dc, "100", None, None, None, false)
        },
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
        .handle_discord_message(dc_text("100", Some("g1"), "u8", "status?"))
        .await;
    assert_eq!(dc_next_sent_session(&mut ws_out_rx), Some(weekly_id));
    state
        .handle_discord_message(dc_text("100", Some("g1"), "u7", "deploy"))
        .await;
    assert_eq!(dc_next_sent_session(&mut ws_out_rx), Some(mains["ops"]));
    state
        .handle_discord_message(dc_text("100", Some("g1"), "u8", "@coder hi"))
        .await;
    assert_eq!(dc_next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
    state
        .handle_discord_message(dc_text("200", None, "u8", "hello"))
        .await;
    assert_eq!(dc_next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
    state
        .handle_discord_message(dc_text("100", Some("g1"), "u8", "/main"))
        .await;
    state
        .handle_discord_message(dc_text("100", Some("g1"), "u8", "back to main"))
        .await;
    assert_eq!(
        dc_next_sent_session(&mut ws_out_rx),
        Some(mains["research"])
    );
    // Inbound messages teach the bridge which channels are DMs.
    assert_eq!(state.channel_is_dm.get("100"), Some(&false));
    assert_eq!(state.channel_is_dm.get("200"), Some(&true));
}

#[tokio::test]
async fn discord_channel_delivery_is_fail_closed_and_inbox_push_respects_routes() {
    use crate::common::route_fixtures::{delivery, postfach_item, route};
    let dc = ChannelKind::Discord;
    let (mut state, _ws_out_rx, mut out_rx) = dc_route_state(&["100", "200", "300"], false);
    state.channel_is_dm.insert("100".to_owned(), false);
    state.channel_is_dm.insert("200".to_owned(), true);
    state.channel_is_dm.insert("300".to_owned(), true);
    let bot_id = Uuid::new_v4();

    // Allowlisted channel: delivered even with push_postfach = false.
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(dc, Some("100"), bot_id),
        })
        .await;
    let sent = dc_digests(&mut out_rx);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "100");
    assert!(sent[0].1.contains("**Morning briefing**"));
    assert!(sent[0].1.contains("3 PRs need review."));

    // Not allowlisted or another channel kind: dropped.
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(dc, Some("999"), bot_id),
        })
        .await;
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(ChannelKind::Telegram, Some("100"), bot_id),
        })
        .await;
    assert!(dc_digests(&mut out_rx).is_empty());

    // No channel: the Inbox targets (DMs).
    state
        .handle_server_frame(ServerFrame::ChannelDelivery {
            delivery: delivery(dc, None, bot_id),
        })
        .await;
    let targets: Vec<String> = dc_digests(&mut out_rx)
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(targets, vec!["200".to_owned(), "300".to_owned()]);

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
    assert!(dc_digests(&mut out_rx).is_empty());

    // `inbox = true` routes replace the DM default.
    let mut state = state.with_routes(vec![route(dc, "100", None, None, None, true)]);
    state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: postfach_item(bot_id),
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    let targets: Vec<String> = dc_digests(&mut out_rx)
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(targets, vec!["100".to_owned()]);
}

#[tokio::test]
async fn discord_resolves_unknown_channel_types_via_rest_and_caches_them() {
    use crate::common::route_fixtures::postfach_item;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock discord server");
    let addr = listener.local_addr().expect("local addr");
    let requests = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&requests);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = head
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            seen.lock().expect("lock").push(path.clone());
            let (status, body) = match path.as_str() {
                "/channels/100" => ("200 OK", r#"{"id":"100","type":0}"#),
                "/channels/200" => ("200 OK", r#"{"id":"200","type":1}"#),
                "/channels/300" => ("200 OK", r#"{"id":"300","type":3}"#),
                _ => (
                    "404 Not Found",
                    r#"{"message":"Unknown Channel","code":10003}"#,
                ),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let (ws_out_tx, _ws_out_rx) = mpsc::channel(8);
    let (discord_out_tx, mut out_rx) = mpsc::channel(16);
    let (internal_tx, _internal_rx) = mpsc::channel(16);
    let cfg = DiscordConfig {
        bot_token_env: "DISCORD_TOKEN".to_owned(),
        allowed_channel_ids: vec![
            "100".to_owned(),
            "200".to_owned(),
            "300".to_owned(),
            "404".to_owned(),
        ],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: true,
    };
    let api =
        DiscordApi::with_base_url(BotToken("test-token".to_owned()), format!("http://{addr}"))
            .expect("api");
    let mut state = DiscordBridgeState::new(
        cfg,
        PathBuf::from("/tmp/hespa-dc-test"),
        api,
        ws_out_tx,
        discord_out_tx,
        internal_tx,
    );

    let bot_id = Uuid::new_v4();
    for _ in 0..2 {
        state
            .handle_server_frame(ServerFrame::PostfachAdded {
                item: postfach_item(bot_id),
                push: true,
                priority: hespa_proto::NotifyPriority::Default,
            })
            .await;
        let targets: Vec<String> = dc_digests(&mut out_rx)
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        assert_eq!(targets, vec!["200".to_owned(), "300".to_owned()]);
    }
    // Each channel was looked up once; the second push used the cache (refusals included).
    let mut paths = requests.lock().expect("lock").clone();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            "/channels/100",
            "/channels/200",
            "/channels/300",
            "/channels/404"
        ]
    );
    assert_eq!(state.channel_is_dm.get("404"), Some(&false));
    server.abort();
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
async fn discord_replies_follow_the_origin_of_each_turn() {
    use crate::chat_core::testkit::{
        assistant_text, permission_request, turn_started, user_message,
    };
    use crate::common::route_fixtures::{bot, route, session};
    use hespa_proto::MessageOrigin;
    let here = || Some(MessageOrigin::channel(ChannelKind::Discord, "100"));
    let replies = |rx: &mut mpsc::Receiver<DiscordOutbound>| {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|o| {
                matches!(
                    o,
                    DiscordOutbound::Message { .. } | DiscordOutbound::PermissionPrompt { .. }
                )
            })
            .count()
    };
    for mirror in [false, true] {
        let (state, mut ws_out_rx, mut out_rx) = dc_route_state(&["100"], false);
        let mut mirror_route = route(ChannelKind::Discord, "100", None, None, None, false);
        mirror_route.mirror = mirror;
        mirror_route.require_mention = Some(false);
        let mut state = state.with_routes(vec![mirror_route]);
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
            .handle_discord_message(dc_text("100", Some("g1"), "u8", "hello"))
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
async fn server_messages_reach_the_bot_only_when_they_address_it() {
    use crate::common::route_fixtures::{bot, route, session};
    // Parsing: a mention, a `<@id>` tag or a reply to the bot addresses it; the leading tag
    // is stripped.
    let frame = |content: &str, extra: Value| {
        let mut d = json!({
            "id": "m1", "channel_id": "100", "guild_id": "g1",
            "author": { "id": "u8", "username": "alice", "bot": false },
            "content": content
        });
        if let (Some(d), Some(extra)) = (d.as_object_mut(), extra.as_object()) {
            d.extend(extra.clone());
        }
        json!({ "op": 0, "t": "MESSAGE_CREATE", "d": d }).to_string()
    };
    let parse = |f: String| parse_gateway_message_create(&f, Some("999")).expect("parse");
    assert!(!parse(frame("lunch?", json!({}))).addressed);
    let tagged = parse(frame("<@!999> run the tests", json!({})));
    assert!(tagged.addressed);
    assert_eq!(tagged.content, "run the tests");
    assert!(
        parse(frame(
            "hey",
            json!({ "mentions": [{ "id": "999", "username": "hespa", "bot": true }] })
        ))
        .addressed
    );
    assert!(
        parse(frame(
            "and the linter",
            json!({ "referenced_message": { "author": { "id": "999", "username": "hespa", "bot": true } } })
        ))
        .addressed
    );

    let (state, mut ws_out_rx, _out_rx) = dc_route_state(&["100", "200"], false);
    let mut state = state;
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

    // Server chatter is ignored; DMs (no guild) are never gated.
    state
        .handle_discord_message(dc_text("100", Some("g1"), "u8", "lunch?"))
        .await;
    assert!(sent(&mut ws_out_rx).is_empty());
    state
        .handle_discord_message(dc_text("200", None, "u8", "direct"))
        .await;
    assert_eq!(sent(&mut ws_out_rx), ["direct"]);
    state
        .handle_discord_message(DiscordMessageCreate {
            addressed: true,
            ..dc_text("100", Some("g1"), "u8", "run the tests")
        })
        .await;
    state
        .handle_discord_message(dc_text("100", Some("g1"), "u8", "@coder deploy"))
        .await;
    assert_eq!(sent(&mut ws_out_rx), ["run the tests", "deploy"]);

    // `require_mention = false` opens the channel again.
    let mut state = state.with_routes(vec![ChannelRoute {
        require_mention: Some(false),
        ..route(ChannelKind::Discord, "100", None, None, None, false)
    }]);
    state
        .handle_discord_message(dc_text("100", Some("g1"), "u8", "lunch?"))
        .await;
    assert_eq!(sent(&mut ws_out_rx), ["lunch?"]);
}
