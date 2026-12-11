//! Tests of the platform-neutral chat core: the state machine is driven directly with
//! daemon frames and inbound messages; the sender task and the full `run_until` loop are
//! exercised with a fake transport and a fake daemon.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use hespa_proto::{
    Bot, ChannelKind, ChannelState, ClientFrame, NeedsYouAction, PermissionBehavior, ServerFrame,
    Session,
};
use tempfile::TempDir;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use super::testkit::{FakeDaemon, FakeOutbox, FakeTransport, assistant_text, event, turn_complete};
use super::*;
use crate::common::route_fixtures;
use crate::interactive::fixtures::{ask_event, bash_event, cancelled_event, plan_event};

const DM: &str = "dm-1";
const GROUP: &str = "group-1";

struct Harness {
    state: CoreState<FakeTransport>,
    transport: Arc<FakeTransport>,
    ws_rx: mpsc::Receiver<ClientFrame>,
    out_rx: mpsc::Receiver<OutJob>,
    internal_rx: mpsc::Receiver<Internal>,
    tmp: TempDir,
    bot: Bot,
    main: Session,
    /// Client-chosen ids of `CreateThread` frames seen so far, by title.
    created: Vec<(String, Uuid, bool)>,
}

fn caps() -> TransportCaps {
    TransportCaps {
        style: TextStyle::Plain,
        chunk_limit: 200,
        ..TransportCaps::default()
    }
}

fn base_config(tmp: &TempDir) -> CoreConfig {
    let options = BridgeOptions {
        ws_url: "ws://127.0.0.1:1/ws".to_owned(),
        data_dir: tmp.path().to_path_buf(),
        routes: Vec::new(),
        collect_debounce_ms: 0,
        voice: testkit::test_voice(None),
    };
    let mut cfg = CoreConfig::new(ChannelKind::Matrix, &options, "coder");
    cfg.allowed_chats = vec![DM.to_owned(), GROUP.to_owned()];
    cfg
}

fn harness_with(caps: TransportCaps, tune: impl FnOnce(&mut CoreConfig)) -> Harness {
    let tmp = TempDir::new().unwrap();
    harness_in(tmp, caps, tune)
}

fn harness_in(tmp: TempDir, caps: TransportCaps, tune: impl FnOnce(&mut CoreConfig)) -> Harness {
    let mut cfg = base_config(&tmp);
    tune(&mut cfg);
    let (transport, _outbox) = FakeTransport::new(ChannelKind::Matrix, caps);
    transport.set_direct(DM);
    let (ws_tx, ws_rx) = mpsc::channel(256);
    let (out_tx, out_rx) = mpsc::channel(256);
    let (internal_tx, internal_rx) = mpsc::channel(64);
    let state = CoreState::new(
        cfg,
        Arc::clone(&transport),
        ws_tx,
        out_tx,
        internal_tx,
        Arc::new(AtomicUsize::new(0)),
    );
    let bot = route_fixtures::bot("coder");
    let main = route_fixtures::session(bot.id, "main", "Main");
    Harness {
        state,
        transport,
        ws_rx,
        out_rx,
        internal_rx,
        tmp,
        bot,
        main,
        created: Vec::new(),
    }
}

fn harness() -> Harness {
    harness_with(caps(), |_| {})
}

impl Harness {
    async fn connect(&mut self) {
        self.state.handle_ws_event(WsEvent::Connected).await;
        self.state
            .handle_server_frame(ServerFrame::Bots {
                bots: vec![self.bot.clone()],
            })
            .await;
        self.state
            .handle_server_frame(ServerFrame::Sessions {
                bot_id: self.bot.id,
                sessions: vec![self.main.clone()],
            })
            .await;
        self.frames();
    }

    fn frames(&mut self) -> Vec<ClientFrame> {
        let mut out = Vec::new();
        while let Ok(f) = self.ws_rx.try_recv() {
            if let ClientFrame::CreateThread {
                title,
                id: Some(id),
                untrusted,
                ..
            } = &f
            {
                self.created.push((title.clone(), *id, *untrusted));
            }
            out.push(f);
        }
        out
    }

    /// Texts queued for sending: `(chat, reply_to, text, kind)`.
    fn texts(&mut self) -> Vec<(String, Option<String>, String, MessageKind)> {
        let mut out = Vec::new();
        while let Ok(job) = self.out_rx.try_recv() {
            if let OutJob::Text {
                target, text, kind, ..
            } = job
            {
                out.push((target.chat, target.reply_to, text, kind));
            }
        }
        out
    }

    async fn inbound(&mut self, msg: InboundMessage) {
        self.state.handle_inbound(msg).await;
    }

    async fn say(&mut self, chat: &str, text: &str) {
        self.inbound(msg(chat, text)).await;
    }

    /// Answers the pending `CreateThread` for `title` like the daemon: a `SessionUpdated`
    /// carrying the client-chosen id.
    async fn new_thread(&mut self, title: &str) -> Session {
        let _ = self.frames();
        let mut session = route_fixtures::session(self.bot.id, "thread", title);
        if let Some(pos) = self.created.iter().position(|(t, _, _)| t == title) {
            session.id = self.created.remove(pos).1;
        }
        self.state
            .handle_server_frame(ServerFrame::SessionUpdated {
                session: session.clone(),
            })
            .await;
        session
    }
}

/// A message from Alice that addresses the bot (mention gating is tested separately).
fn msg(chat: &str, text: &str) -> InboundMessage {
    InboundMessage {
        chat: chat.to_owned(),
        sender: Some("@alice:example.org".to_owned()),
        is_dm: chat == DM,
        text: text.to_owned(),
        addressed: true,
        ..InboundMessage::default()
    }
}

fn sent_messages(frames: &[ClientFrame]) -> Vec<(Uuid, String, bool)> {
    frames
        .iter()
        .filter_map(|f| match f {
            ClientFrame::SendMessage {
                session_id,
                text,
                untrusted,
                ..
            } => Some((*session_id, text.clone(), *untrusted)),
            _ => None,
        })
        .collect()
}

#[test]
fn parses_commands_and_text_answers() {
    assert_eq!(parse_command("/help"), Some(CoreCommand::Help));
    assert_eq!(
        parse_command("/threads @ops"),
        Some(CoreCommand::Threads {
            bot: Some("ops".to_owned())
        })
    );
    assert_eq!(
        parse_command("/thread  fix the build "),
        Some(CoreCommand::Thread {
            title: "fix the build".to_owned()
        })
    );
    assert_eq!(parse_command("/compact"), None);
    assert_eq!(parse_command("hello"), None);

    assert_eq!(
        parse_permission_reply("Allow"),
        Some((PermWord::Allow, None, None))
    );
    assert_eq!(
        parse_permission_reply("/deny #3 not now"),
        Some((PermWord::Deny, Some(3), Some("not now".to_owned())))
    );
    assert_eq!(parse_permission_reply("allow it please"), None);
    assert_eq!(parse_permission_reply("always #x"), None);
    assert_eq!(parse_permission_reply("allowance"), None);

    assert_eq!(
        parse_plan_reply("approve"),
        Some((PromptAction::PlanApproveAuto, None))
    );
    assert_eq!(
        parse_plan_reply("Approve manual."),
        Some((PromptAction::PlanApproveManual, None))
    );
    assert_eq!(
        parse_plan_reply("keep planning: add tests"),
        Some((PromptAction::PlanKeepPlanning, Some("add tests".to_owned())))
    );
    assert_eq!(parse_plan_reply("looks good"), None);
}

#[tokio::test]
async fn dm_message_goes_to_main_and_replies_stream_back() {
    let mut h = harness();
    h.connect().await;
    h.say(DM, "hello there").await;
    let frames = h.frames();
    assert!(frames.iter().any(
        |f| matches!(f, ClientFrame::Subscribe { session_id, .. } if *session_id == h.main.id)
    ));
    assert_eq!(
        sent_messages(&frames),
        vec![(h.main.id, "hello there".to_owned(), false)]
    );

    h.state
        .handle_session_event(assistant_text(h.main.id, 1, "Hi!"))
        .await;
    h.state
        .handle_session_event(turn_complete(h.main.id, 2, Some("Hi!")))
        .await;
    let texts = h.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert_eq!(texts[0].0, DM);
    assert_eq!(texts[0].2, "Hi!");
    assert_eq!(texts[0].3, MessageKind::Reply);

    // `@bot` prefix routing to an unknown bot answers with a hint.
    h.say(DM, "@ghost hi").await;
    let texts = h.texts();
    assert!(texts[0].2.contains("Bot @ghost not found"), "{texts:?}");
}

#[tokio::test]
async fn stored_session_chats_get_replies_after_a_daemon_restart() {
    let mut h = harness();
    h.state.handle_ws_event(WsEvent::Connected).await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::ListChannelChats {
            channel: ChannelKind::Matrix
        }
    )));
    let stored = |chat: &str| hespa_proto::ChannelSessionChat {
        session_id: h.main.id,
        bot_id: h.bot.id,
        chat: chat.to_owned(),
        last_seq: 3,
        updated_at: chrono::Utc::now(),
    };
    let chats = vec![stored("!gone:example.org"), stored(DM)];
    h.state
        .handle_server_frame(ServerFrame::ChannelChats {
            channel: ChannelKind::Matrix,
            chats,
        })
        .await;
    let frames = h.frames();
    assert!(frames.iter().any(|f| matches!(
        f,
        ClientFrame::Subscribe { session_id, after_seq: 3, .. } if *session_id == h.main.id
    )));

    // A turn that resumed after the restart answers in the chat.
    h.state
        .handle_session_event(assistant_text(h.main.id, 4, "resumed reply"))
        .await;
    let texts = h.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert_eq!(
        (texts[0].0.as_str(), texts[0].2.as_str()),
        (DM, "resumed reply")
    );
}

/// An engine error is posted once: the turn's `TurnComplete` repeats it as
/// `result_text` (ACP, Codex, OpenCode), which must not become a second message.
#[tokio::test]
async fn engine_errors_are_posted_once() {
    let mut h = harness();
    h.connect().await;
    h.say(DM, "hello").await;
    let _ = h.frames();
    let msg = "model not available";
    h.state
        .handle_session_event(event(
            h.main.id,
            1,
            json!({"kind": "error", "message": msg}),
        ))
        .await;
    let mut done = turn_complete(h.main.id, 2, Some(msg));
    if let hespa_proto::EventPayload::TurnComplete { is_error, .. } = &mut done.payload {
        *is_error = true;
    }
    h.state.handle_session_event(done).await;
    let texts = h.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].2.contains(msg));

    // A different result text of the next turn is still posted.
    h.state
        .handle_session_event(turn_complete(h.main.id, 3, Some("all good")))
        .await;
    let texts = h.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert_eq!(texts[0].2, "all good");
}

#[tokio::test]
async fn messages_wait_for_bots_and_sessions() {
    let mut h = harness();
    h.state.handle_ws_event(WsEvent::Connected).await;
    h.say(DM, "early").await;
    assert!(
        h.frames()
            .iter()
            .any(|f| matches!(f, ClientFrame::ListBots))
    );
    h.state
        .handle_server_frame(ServerFrame::Bots {
            bots: vec![h.bot.clone()],
        })
        .await;
    assert!(sent_messages(&h.frames()).is_empty());
    h.state
        .handle_server_frame(ServerFrame::Sessions {
            bot_id: h.bot.id,
            sessions: vec![h.main.clone()],
        })
        .await;
    assert_eq!(sent_messages(&h.frames()).len(), 1);

    let mut h = harness();
    h.say(DM, "offline").await;
    assert!(h.texts()[0].2.contains("disconnected"));
}

#[tokio::test]
async fn pairing_is_fail_closed_with_cooldown_and_can_be_disabled() {
    let mut h = harness();
    h.connect().await;
    let stranger = InboundMessage {
        is_dm: true,
        ..msg("dm-new", "hi")
    };
    h.inbound(stranger.clone()).await;
    h.inbound(stranger.clone()).await;
    let frames = h.frames();
    let pairing: Vec<_> = frames
        .iter()
        .filter(|f| matches!(f, ClientFrame::CreatePairingCode { .. }))
        .collect();
    assert_eq!(pairing.len(), 1, "cooldown applies: {frames:?}");
    assert!(matches!(
        pairing[0],
        ClientFrame::CreatePairingCode { channel: ChannelKind::Matrix, external_id, .. } if external_id == "dm-new"
    ));
    assert!(sent_messages(&frames).is_empty());

    let code: hespa_proto::ChannelPairingCode = serde_json::from_value(serde_json::json!({
        "code": "ABC123", "channel": "matrix", "external_id": "dm-new", "display_name": "x",
        "created_at": "2026-12-10T00:00:00Z", "expires_at": "2026-12-10T01:00:00Z"
    }))
    .unwrap();
    h.state
        .handle_server_frame(ServerFrame::PairingCodes { codes: vec![code] })
        .await;
    let texts = h.texts();
    assert_eq!(texts[0].0, "dm-new");
    assert!(texts[0].2.contains("hespa pairing approve matrix ABC123"));

    h.state
        .handle_server_frame(ServerFrame::PairingResolved {
            code: "ABC123".to_owned(),
            approved: true,
            channel: ChannelKind::Matrix,
            external_id: "dm-new".to_owned(),
            persisted: true,
            persist_error: None,
        })
        .await;
    assert!(h.texts()[0].2.contains("Pairing approved"));
    h.inbound(stranger).await;
    assert_eq!(sent_messages(&h.frames()).len(), 1);

    // Unknown shared rooms never get pairing codes.
    h.say("room-unknown", "hi").await;
    assert!(h.frames().is_empty());

    // Pairing disabled: dropped silently.
    let mut h = harness_with(
        TransportCaps {
            pairing: false,
            ..caps()
        },
        |_| {},
    );
    h.connect().await;
    h.inbound(InboundMessage {
        is_dm: true,
        ..msg("dm-x", "hi")
    })
    .await;
    assert!(h.frames().is_empty());
    assert!(h.texts().is_empty());
}

#[tokio::test]
async fn sender_allowlist_applies_to_shared_chats_only() {
    let mut h = harness_with(caps(), |cfg| {
        cfg.allowed_user_ids = vec!["@boss:example.org".to_owned()];
    });
    h.connect().await;
    h.say(GROUP, "from alice").await;
    assert!(sent_messages(&h.frames()).is_empty());
    h.inbound(InboundMessage {
        sender: Some("@boss:example.org".to_owned()),
        ..msg(GROUP, "from boss")
    })
    .await;
    assert_eq!(sent_messages(&h.frames()).len(), 1);
    h.say(DM, "dm from alice").await;
    assert_eq!(sent_messages(&h.frames()).len(), 1);
}

fn conv_msg(chat: &str, key: &str, text: &str, reply_ref: &str) -> InboundMessage {
    InboundMessage {
        conversation: Some(ConversationKey {
            key: key.to_owned(),
            title: "Email: Quarterly report".to_owned(),
            reply_ref: Some(reply_ref.to_owned()),
        }),
        untrusted: true,
        ..msg(chat, text)
    }
}

#[tokio::test]
async fn conversations_get_one_persistent_untrusted_thread() {
    let per_turn = TransportCaps {
        reply_per_turn: true,
        pairing: false,
        remote_control: false,
        ..caps()
    };
    let mut h = harness_with(per_turn, |_| {});
    h.connect().await;
    h.inbound(conv_msg(DM, "<root@x>", "first", "ref-1")).await;
    h.inbound(conv_msg(DM, "<root@x>", "second", "ref-2")).await;
    let frames = h.frames();
    let creates: Vec<_> = frames
        .iter()
        .filter(|f| matches!(f, ClientFrame::CreateThread { .. }))
        .collect();
    assert_eq!(creates.len(), 1, "one thread per conversation: {frames:?}");
    assert!(matches!(
        creates[0],
        ClientFrame::CreateThread { title, worktree: false, untrusted: true, id: Some(_), .. } if title == "Email: Quarterly report"
    ));
    assert!(sent_messages(&frames).is_empty());

    let thread = h.new_thread("Email: Quarterly report").await;
    let sent = sent_messages(&h.frames());
    assert_eq!(
        sent,
        vec![
            (thread.id, "first".to_owned(), true),
            (thread.id, "second".to_owned(), true)
        ]
    );

    // Replies are collected per turn and thread to the latest message.
    h.state
        .handle_session_event(assistant_text(thread.id, 1, "Part one."))
        .await;
    h.state
        .handle_session_event(assistant_text(thread.id, 2, "Part two."))
        .await;
    assert!(h.texts().is_empty());
    h.state
        .handle_session_event(turn_complete(thread.id, 3, Some("Part two.")))
        .await;
    let texts = h.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert_eq!(texts[0].1.as_deref(), Some("ref-2"));
    assert_eq!(texts[0].2, "Part one.\n\nPart two.");

    // A later message reuses the thread; the mapping survives a restart.
    h.inbound(conv_msg(DM, "<root@x>", "third", "ref-3")).await;
    assert_eq!(
        sent_messages(&h.frames()),
        vec![(thread.id, "third".to_owned(), true)]
    );
    let path = h.tmp.path().join("channels").join("matrix-threads.json");
    assert!(path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let (tmp, bot, main) = (h.tmp, h.bot.clone(), h.main.clone());
    let mut h2 = harness_in(tmp, per_turn, |_| {});
    h2.bot = bot;
    h2.main = main.clone();
    h2.state.handle_ws_event(WsEvent::Connected).await;
    h2.state
        .handle_server_frame(ServerFrame::Bots {
            bots: vec![h2.bot.clone()],
        })
        .await;
    h2.state
        .handle_server_frame(ServerFrame::Sessions {
            bot_id: h2.bot.id,
            sessions: vec![main, thread.clone()],
        })
        .await;
    h2.frames();
    h2.inbound(conv_msg(DM, "<root@x>", "after restart", "ref-4"))
        .await;
    let frames = h2.frames();
    assert!(
        !frames
            .iter()
            .any(|f| matches!(f, ClientFrame::CreateThread { .. }))
    );
    assert_eq!(
        sent_messages(&frames),
        vec![(thread.id, "after restart".to_owned(), true)]
    );
    // Events of the restored thread reach the conversation even without a new origin.
    h2.state
        .handle_session_event(assistant_text(thread.id, 9, "Back."))
        .await;
    h2.state
        .handle_session_event(turn_complete(thread.id, 10, None))
        .await;
    let texts = h2.texts();
    assert_eq!(texts[0].1.as_deref(), Some("ref-4"));
}

#[tokio::test]
async fn untrusted_messages_without_conversation_never_reach_main() {
    let mut h = harness();
    h.connect().await;
    h.inbound(InboundMessage {
        untrusted: true,
        ..msg(GROUP, "external text")
    })
    .await;
    let frames = h.frames();
    assert!(sent_messages(&frames).is_empty());
    assert!(frames.iter().any(
        |f| matches!(f, ClientFrame::CreateThread { title, .. } if title == "Matrix: group-1")
    ));
    let thread = h.new_thread("Matrix: group-1").await;
    assert_eq!(
        sent_messages(&h.frames()),
        vec![(thread.id, "external text".to_owned(), true)]
    );
}

#[tokio::test]
async fn permission_prompts_are_answered_by_text() {
    let mut h = harness();
    h.connect().await;
    h.say(DM, "run the tests").await;
    h.frames();
    h.state
        .handle_session_event(bash_event(h.main.id, 1, "req-1", true))
        .await;
    let texts = h.texts();
    assert_eq!(texts[0].3, MessageKind::Prompt);
    assert!(
        texts[0].2.contains("Permission requested: Bash"),
        "{}",
        texts[0].2
    );
    assert!(texts[0].2.contains("Prompt #1"));
    assert!(texts[0].2.contains("always"));

    // Normal chat is not swallowed.
    h.say(DM, "what are you doing?").await;
    assert_eq!(sent_messages(&h.frames()).len(), 1);

    h.say(DM, "always").await;
    let frames = h.frames();
    assert!(frames.iter().any(|f| matches!(
        f,
        ClientFrame::RespondPermission { request_id, behavior: PermissionBehavior::AllowAlways, .. }
            if request_id == "req-1"
    )));
    assert!(h.texts()[0].2.contains("Always allowed"));

    // A prompt without suggestions refuses `always`; `deny #N reason` picks by number.
    h.state
        .handle_session_event(bash_event(h.main.id, 2, "req-2", false))
        .await;
    h.state
        .handle_session_event(bash_event(h.main.id, 3, "req-3", false))
        .await;
    let prompts = h.texts();
    assert!(prompts[0].2.contains("Prompt #2"));
    assert!(!prompts[0].2.contains("`always`") && !prompts[0].2.contains(", always"));
    h.say(DM, "always").await;
    assert!(h.texts()[0].2.contains("no \"always allow\" rule"));
    assert!(h.frames().is_empty());
    h.say(DM, "deny #2 not now").await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::RespondPermission { request_id, behavior: PermissionBehavior::Reject { reason }, .. }
            if request_id == "req-2" && reason.as_deref() == Some("not now")
    )));
    h.texts();
    // Without a number the most recent prompt is answered.
    h.say(DM, "allow").await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::RespondPermission { request_id, behavior: PermissionBehavior::AllowOnce, .. }
            if request_id == "req-3"
    )));

    // Withdrawn prompts no longer take answers.
    h.state
        .handle_session_event(bash_event(h.main.id, 4, "req-4", false))
        .await;
    h.state
        .handle_session_event(cancelled_event(h.main.id, 5, "req-4"))
        .await;
    h.texts();
    h.say(DM, "allow").await;
    let frames = h.frames();
    assert!(
        !frames
            .iter()
            .any(|f| matches!(f, ClientFrame::RespondPermission { .. }))
    );
    assert_eq!(sent_messages(&frames).len(), 1, "plain chat again");
}

#[tokio::test]
async fn reply_to_a_prompt_message_answers_that_prompt() {
    let mut h = harness();
    h.connect().await;
    h.say(DM, "go").await;
    h.frames();
    h.state
        .handle_session_event(bash_event(h.main.id, 1, "req-a", false))
        .await;
    h.state
        .handle_session_event(bash_event(h.main.id, 2, "req-b", false))
        .await;
    h.texts();
    h.state
        .handle_internal(Internal::PromptSent {
            request_id: "req-a".to_owned(),
            message_ref: "$evt-a".to_owned(),
        })
        .await;
    h.inbound(InboundMessage {
        reply_to_ref: Some("$evt-a".to_owned()),
        ..msg(DM, "allow")
    })
    .await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::RespondPermission { request_id, .. } if request_id == "req-a"
    )));
}

#[tokio::test]
async fn questions_and_plans_are_answered_by_text() {
    let mut h = harness();
    h.connect().await;
    h.say(DM, "plan it").await;
    h.frames();
    h.state
        .handle_session_event(ask_event(h.main.id, 1, "q-1"))
        .await;
    let prompt = &h.texts()[0];
    assert!(prompt.2.contains("Which color?"));
    assert!(!prompt.2.contains("Tap"), "no buttons on this channel");
    h.say(DM, "1: 2").await;
    assert!(h.texts()[0].2.contains("Still waiting for question 2"));
    h.say(DM, "2: 1,3").await;
    let frames = h.frames();
    let answers = frames.iter().find_map(|f| match f {
        ClientFrame::AnswerQuestion {
            request_id,
            answers,
            ..
        } if request_id == "q-1" => Some(answers.clone()),
        _ => None,
    });
    let answers = answers.unwrap();
    assert_eq!(
        answers.get("Which color?").map(String::as_str),
        Some("Blue")
    );
    assert_eq!(
        answers.get("Which toppings?").map(String::as_str),
        Some("Cheese, Olives")
    );
    assert!(h.texts()[0].2.contains("Answered"));

    h.state
        .handle_session_event(plan_event(h.main.id, 2, "p-1"))
        .await;
    let prompt = &h.texts()[0];
    assert!(prompt.2.contains("Plan ready for review"));
    assert!(prompt.2.contains("approve manual"));
    // Plain chat does not decide a plan.
    h.say(DM, "interesting").await;
    assert_eq!(sent_messages(&h.frames()).len(), 1);
    h.say(DM, "approve").await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::RespondPermission { request_id, behavior: PermissionBehavior::AllowAlways, .. }
            if request_id == "p-1"
    )));
    h.texts();

    h.state
        .handle_session_event(plan_event(h.main.id, 3, "p-2"))
        .await;
    h.texts();
    h.say(DM, "keep planning").await;
    assert!(h.texts()[0].2.contains("feedback"));
    h.say(DM, "add tests first").await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::RespondPermission { request_id, behavior: PermissionBehavior::Reject { reason }, .. }
            if request_id == "p-2" && reason.as_deref() == Some("add tests first")
    )));
}

#[tokio::test]
async fn without_remote_control_prompts_point_to_the_app_and_commands_are_refused() {
    let mut h = harness_with(
        TransportCaps {
            remote_control: false,
            ..caps()
        },
        |_| {},
    );
    h.connect().await;
    h.say(DM, "hi").await;
    h.frames();
    h.state
        .handle_session_event(bash_event(h.main.id, 1, "req-1", true))
        .await;
    let texts = h.texts();
    assert!(
        texts[0].2.contains("Answer it in the Hespa app"),
        "{texts:?}"
    );
    h.say(DM, "allow").await;
    let frames = h.frames();
    assert!(
        !frames
            .iter()
            .any(|f| matches!(f, ClientFrame::RespondPermission { .. }))
    );
    assert_eq!(sent_messages(&frames).len(), 1);
    h.say(DM, "/bots").await;
    assert!(h.texts()[0].2.contains("not available"));
    h.say(DM, "/help").await;
    assert!(h.texts()[0].2.contains("/status"));
}

#[tokio::test]
async fn commands_switch_threads_stop_and_list() {
    let mut h = harness();
    h.connect().await;
    h.say(DM, "/bots").await;
    assert!(
        h.frames()
            .iter()
            .any(|f| matches!(f, ClientFrame::ListBots))
    );
    h.state
        .handle_server_frame(ServerFrame::Bots {
            bots: vec![h.bot.clone()],
        })
        .await;
    assert!(h.texts()[0].2.contains("@coder (default)"));

    h.say(DM, "/thread Release prep").await;
    assert!(
        h.frames().iter().any(
            |f| matches!(f, ClientFrame::CreateThread { title, .. } if title == "Release prep")
        )
    );
    let thread = h.new_thread("Release prep").await;
    assert!(h.texts()[0].2.contains("Switched to thread Release prep"));
    h.say(DM, "in the thread").await;
    assert_eq!(sent_messages(&h.frames())[0].0, thread.id);

    h.say(DM, "/stop").await;
    assert!(
        h.frames().iter().any(
            |f| matches!(f, ClientFrame::Interrupt { session_id } if *session_id == thread.id)
        )
    );
    h.texts();

    h.say(DM, "/main").await;
    h.say(DM, "back in main").await;
    assert_eq!(sent_messages(&h.frames())[0].0, h.main.id);

    h.say(DM, "/threads").await;
    assert!(
        h.frames()
            .iter()
            .any(|f| matches!(f, ClientFrame::ListSessions { .. }))
    );
    h.texts();
    h.state
        .handle_server_frame(ServerFrame::Sessions {
            bot_id: h.bot.id,
            sessions: vec![h.main.clone(), thread],
        })
        .await;
    assert!(h.texts()[0].2.contains("[thread] Release prep"));

    h.say(DM, "/status").await;
    assert!(h.texts()[0].2.contains("Hespa Matrix bridge"));
}

#[tokio::test]
async fn needs_lists_and_acts_by_text() {
    let mut h = harness();
    h.connect().await;
    h.say(DM, "/needs").await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::ListNeedsYou {
            include_remote: false
        }
    )));
    let snapshot = crate::needs::sample_needs_snapshot();
    h.state
        .handle_server_frame(ServerFrame::NeedsYou {
            snapshot: snapshot.clone(),
        })
        .await;
    let list = &h.texts()[0].2;
    assert!(list.contains("Bash: cargo test"));
    assert!(list.starts_with("Needs you"));
    assert!(!list.contains("Tap a button"));
    h.say(DM, "/needs ack kanban:2222").await;
    let kanban = snapshot.items[1].id.clone();
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::NeedsYouAct { item_id, action: NeedsYouAction::Ack, .. } if *item_id == kanban
    )));
    h.state
        .handle_server_frame(ServerFrame::NeedsYouActed {
            item_id: kanban,
            host: None,
            detail: "Acknowledged.".to_owned(),
        })
        .await;
    assert!(h.texts()[0].2.ends_with("Acknowledged."));
}

#[tokio::test]
async fn inbox_pushes_and_deliveries_follow_the_rules() {
    let mut h = harness();
    h.connect().await;
    let item = route_fixtures::postfach_item(h.bot.id);
    h.state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: item.clone(),
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    let texts = h.texts();
    assert_eq!(texts.len(), 1, "DM only: {texts:?}");
    assert_eq!(texts[0].0, DM);
    assert_eq!(texts[0].3, MessageKind::InboxDigest);
    assert!(texts[0].2.contains("Nightly build green"));
    h.state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: item.clone(),
            push: false,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    assert!(h.texts().is_empty());

    let results = |frames: Vec<ClientFrame>| {
        frames
            .into_iter()
            .filter_map(|f| match f {
                ClientFrame::ChannelDeliveryResult { chats, error, .. } => Some((chats, error)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let _ = h.frames();
    let mut delivery = route_fixtures::delivery(ChannelKind::Matrix, Some(GROUP), h.bot.id);
    delivery.files = vec![hespa_proto::DeliverableFile {
        id: "d1".to_owned(),
        path: "/nonexistent/report.pdf".to_owned(),
        filename: "report.pdf".to_owned(),
        kind: hespa_proto::DeliverableKind::Document,
        mime_type: "application/pdf".to_owned(),
        size_bytes: 4,
    }];
    h.state
        .handle_server_frame(ServerFrame::ChannelDelivery { delivery })
        .await;
    let mut texts = Vec::new();
    let mut files = Vec::new();
    let mut reports = Vec::new();
    while let Ok(job) = h.out_rx.try_recv() {
        match job {
            OutJob::Text {
                target, text, kind, ..
            } => texts.push((target.chat, text, kind)),
            OutJob::Files {
                target,
                files: f,
                report,
            } => {
                files.push((target.chat, f.len()));
                reports.push(report.expect("channel_send waits for the upload"));
            }
            _ => {}
        }
    }
    assert_eq!(texts[0].0, GROUP);
    assert_eq!(texts[0].2, MessageKind::Delivery);
    assert!(texts[0].1.contains("Morning briefing [@coder]"));
    assert_eq!(files, vec![(GROUP.to_owned(), 1)]);
    // The result waits for the upload.
    tokio::task::yield_now().await;
    assert!(results(h.frames()).is_empty());
    for report in reports {
        let _ = report.send(Vec::new());
    }
    let mut done = Vec::new();
    for _ in 0..100 {
        done = results(h.frames());
        if !done.is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(done, vec![(vec![GROUP.to_owned()], None)]);
    let dropped = route_fixtures::delivery(ChannelKind::Matrix, Some("room-x"), h.bot.id);
    h.state
        .handle_server_frame(ServerFrame::ChannelDelivery { delivery: dropped })
        .await;
    assert!(h.texts().is_empty());
    let refused = results(h.frames());
    assert_eq!(refused.len(), 1);
    assert!(
        refused[0]
            .1
            .as_deref()
            .is_some_and(|e| e.contains("allowlist"))
    );
    let other = route_fixtures::delivery(ChannelKind::Slack, Some(GROUP), h.bot.id);
    h.state
        .handle_server_frame(ServerFrame::ChannelDelivery { delivery: other })
        .await;
    assert!(h.texts().is_empty());
    let to_inbox = route_fixtures::delivery(ChannelKind::Matrix, None, h.bot.id);
    h.state
        .handle_server_frame(ServerFrame::ChannelDelivery { delivery: to_inbox })
        .await;
    assert_eq!(h.texts()[0].0, DM);

    // Inbox routes replace the DM rule (only allowlisted routed chats).
    let mut h = harness_with(caps(), |cfg| {
        cfg.routes = vec![
            route_fixtures::route(ChannelKind::Matrix, GROUP, None, None, None, true),
            route_fixtures::route(ChannelKind::Matrix, "room-x", None, None, None, true),
        ];
    });
    h.connect().await;
    h.state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item,
            push: true,
            priority: hespa_proto::NotifyPriority::Default,
        })
        .await;
    let chats: Vec<String> = h.texts().into_iter().map(|t| t.0).collect();
    assert_eq!(chats, vec![GROUP.to_owned()]);
}

#[tokio::test]
async fn urgent_inbox_pushes_carry_a_priority_badge() {
    let mut h = harness();
    h.connect().await;
    h.state
        .handle_server_frame(ServerFrame::PostfachAdded {
            item: route_fixtures::postfach_item(h.bot.id),
            push: true,
            priority: hespa_proto::NotifyPriority::Urgent,
        })
        .await;
    let texts = h.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].2.contains("🚨 Urgent · Inbox"), "{}", texts[0].2);
}

#[tokio::test]
async fn routes_pick_bot_and_pin_sessions() {
    let mut h = harness_with(caps(), |cfg| {
        cfg.routes = vec![route_fixtures::route(
            ChannelKind::Matrix,
            GROUP,
            None,
            Some("ops"),
            Some("Ops room"),
            false,
        )];
    });
    let ops = route_fixtures::bot("ops");
    let ops_main = route_fixtures::session(ops.id, "main", "Main");
    let ops_room = route_fixtures::session(ops.id, "thread", "Ops room");
    h.connect().await;
    h.state
        .handle_server_frame(ServerFrame::Bots {
            bots: vec![h.bot.clone(), ops.clone()],
        })
        .await;
    h.state
        .handle_server_frame(ServerFrame::Sessions {
            bot_id: ops.id,
            sessions: vec![ops_main, ops_room.clone()],
        })
        .await;
    h.frames();
    h.say(GROUP, "status?").await;
    assert_eq!(sent_messages(&h.frames())[0].0, ops_room.id);
    h.say(GROUP, "@coder hi").await;
    assert_eq!(sent_messages(&h.frames())[0].0, h.main.id);
}

#[tokio::test]
async fn debounce_merges_bursts() {
    let mut h = harness_with(caps(), |cfg| cfg.collect_debounce_ms = 50);
    h.connect().await;
    h.say(DM, "one").await;
    h.say(DM, "two").await;
    assert!(sent_messages(&h.frames()).is_empty());
    h.state
        .flush_debounced(Instant::now() + Duration::from_millis(100))
        .await;
    assert_eq!(sent_messages(&h.frames())[0].1, "one\n\ntwo");
}

#[tokio::test]
async fn media_is_downloaded_after_authorization_and_voice_is_transcribed() {
    let mut h = harness();
    h.connect().await;
    h.transport
        .media
        .lock()
        .unwrap()
        .insert("mxc://hs/pic".to_owned(), vec![1, 2, 3]);
    h.inbound(InboundMessage {
        media: vec![InboundMedia {
            kind: MediaKind::Image,
            source: "mxc://hs/pic".to_owned(),
            filename: Some("pic.png".to_owned()),
            mime_type: Some("image/png".to_owned()),
            size: Some(3),
        }],
        ..msg(DM, "look")
    })
    .await;
    let Some(Internal::Prepared(prepared)) = h.internal_rx.recv().await else {
        panic!("expected a prepared message");
    };
    assert_eq!(prepared.attachments.len(), 1);
    assert!(
        matches!(&prepared.attachments[0], Attachment::Image { path, .. } if path.ends_with("pic.png"))
    );
    h.state.handle_internal(Internal::Prepared(prepared)).await;
    let frames = h.frames();
    assert!(frames.iter().any(|f| matches!(
        f,
        ClientFrame::SendMessage { text, attachments, .. } if text == "look" && attachments.len() == 1
    )));

    // Unauthorized media is never downloaded.
    h.inbound(InboundMessage {
        media: vec![InboundMedia {
            kind: MediaKind::Image,
            source: "mxc://hs/pic".to_owned(),
            filename: None,
            mime_type: None,
            size: None,
        }],
        ..msg("room-unknown", "")
    })
    .await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), h.internal_rx.recv())
            .await
            .is_err()
    );

    // Voice without a transcription backend: a setup notice, the audio is still forwarded.
    let audio = h.tmp.path().join("note.ogg");
    std::fs::write(&audio, b"ogg").unwrap();
    h.inbound(InboundMessage {
        audio: Some(audio.clone()),
        ..msg(DM, "")
    })
    .await;
    let Some(Internal::Notice { text, .. }) = h.internal_rx.recv().await else {
        panic!("expected a notice");
    };
    assert!(text.contains("not available"), "{text}");

    // Voice with a (fake) whisper command: the transcript is the message.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script_dir = h.tmp.path().join("stt");
        std::fs::create_dir_all(&script_dir).unwrap();
        let script = script_dir.join("whisper");
        std::fs::write(&script, "#!/bin/sh\necho \"transcribed words\"\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut h2 = harness_with(caps(), |cfg| {
            cfg.voice = testkit::test_voice(Some(script_dir.as_os_str()));
        });
        h2.connect().await;
        h2.inbound(InboundMessage {
            audio: Some(audio),
            ..msg(DM, "")
        })
        .await;
        let Some(Internal::Prepared(prepared)) = h2.internal_rx.recv().await else {
            panic!("expected a transcribed message");
        };
        assert_eq!(prepared.text, "transcribed words");
    }
}

#[tokio::test]
async fn status_is_reported_on_connect_and_on_change() {
    let mut h = harness();
    h.state.handle_ws_event(WsEvent::Connected).await;
    h.state
        .handle_server_frame(ServerFrame::HelloAck {
            protocol_version: hespa_proto::PROTOCOL_VERSION,
            min_protocol_version: 1,
            daemon_version: "1".to_owned(),
            claude_version: None,
            host_name: "h".to_owned(),
            engines: Vec::new(),
            active_goals: Vec::new(),
            active_loops: Vec::new(),
            kanban_open_count: 0,
            hooks_count: 0,
            config_issues: Vec::new(),
            features: Vec::new(),
        })
        .await;
    let reports = |frames: Vec<ClientFrame>| -> Vec<ChannelStatusReport> {
        frames
            .into_iter()
            .filter_map(|f| match f {
                ClientFrame::ReportChannelStatus { report } => Some(report),
                _ => None,
            })
            .collect()
    };
    let first = reports(h.frames());
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].state, ChannelState::Starting);
    assert_eq!(first[0].channel, ChannelKind::Matrix);

    h.state
        .handle_core_event(CoreEvent::Account("@hespa:example.org".to_owned()))
        .await;
    h.state
        .handle_core_event(CoreEvent::Status {
            state: ChannelState::Connected,
            detail: None,
        })
        .await;
    let changed = reports(h.frames());
    assert_eq!(
        changed.last().map(|r| r.state),
        Some(ChannelState::Connected)
    );
    assert_eq!(
        changed.last().and_then(|r| r.account.clone()).as_deref(),
        Some("@hespa:example.org")
    );
    h.state
        .handle_core_event(CoreEvent::Status {
            state: ChannelState::Connected,
            detail: None,
        })
        .await;
    h.state.report_status(false).await;
    assert!(
        reports(h.frames()).is_empty(),
        "unchanged status is not re-sent"
    );
    h.state
        .handle_core_event(CoreEvent::Status {
            state: ChannelState::Degraded,
            detail: Some("sync failed".to_owned()),
        })
        .await;
    let degraded = reports(h.frames());
    assert_eq!(degraded[0].detail.as_deref(), Some("sync failed"));
}

#[tokio::test]
async fn permanent_rejections_are_dead_lettered_without_retries() {
    let (transport, mut outbox) = FakeTransport::new(ChannelKind::Email, caps());
    let tmp = TempDir::new().unwrap();
    let mut queue = OutboundQueue::with_path(tmp.path().join("q.jsonl"), 86_400, queue_chunker);
    let (internal_tx, mut internal_rx) = mpsc::channel(8);
    let target = ChatTarget::chat("bob@example.org");

    // First attempt rejected (e.g. SMTP 550): dead letter at once, nothing left queued.
    transport
        .reject_next
        .store(1, std::sync::atomic::Ordering::SeqCst);
    send_or_enqueue(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        target.clone(),
        "hello".to_owned(),
        MessageKind::Reply,
        None,
        None,
    )
    .await;
    assert!(queue.is_empty());
    let Ok(Internal::DeadLetter(dead)) = internal_rx.try_recv() else {
        panic!("expected an immediate dead letter");
    };
    assert_eq!(dead.entry.attempts, 1);
    assert!(dead.reason.contains("550"), "{}", dead.reason);
    assert!(outbox.drain().is_empty());

    // A temporary failure is retried; a rejection on the retry ends it there.
    transport
        .fail_next
        .store(1, std::sync::atomic::Ordering::SeqCst);
    send_or_enqueue(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        target,
        "again".to_owned(),
        MessageKind::Reply,
        None,
        None,
    )
    .await;
    assert_eq!(queue.len(), 1);
    assert!(internal_rx.try_recv().is_err());
    transport
        .reject_next
        .store(1, std::sync::atomic::Ordering::SeqCst);
    retry_due(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        now_epoch_secs() + 3_600,
    )
    .await;
    assert!(queue.is_empty());
    assert!(matches!(
        internal_rx.try_recv(),
        Ok(Internal::DeadLetter(dead)) if dead.entry.attempts == 2
    ));
}

#[tokio::test]
async fn sender_chunks_queues_failures_and_reports_dead_letters() {
    let (transport, mut outbox) = FakeTransport::new(
        ChannelKind::Matrix,
        TransportCaps {
            chunk_limit: 10,
            ..caps()
        },
    );
    let tmp = TempDir::new().unwrap();
    let mut queue = OutboundQueue::with_path(tmp.path().join("q.jsonl"), 60, queue_chunker);
    let (internal_tx, mut internal_rx) = mpsc::channel(8);
    let target = ChatTarget {
        chat: DM.to_owned(),
        reply_to: Some("ref".to_owned()),
    };
    send_or_enqueue(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        target.clone(),
        "aaaa bbbb cccc dddd".to_owned(),
        MessageKind::Reply,
        Some("Subject".to_owned()),
        None,
    )
    .await;
    let sent = outbox.drain();
    assert!(sent.len() >= 2, "{sent:?}");
    assert!(sent.iter().all(|m| m.reply_to.as_deref() == Some("ref")));
    assert!(sent.iter().all(|m| m.title.as_deref() == Some("Subject")));
    assert!(queue.is_empty());

    transport
        .fail_next
        .store(1, std::sync::atomic::Ordering::SeqCst);
    send_or_enqueue(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        target.clone(),
        "retry me".to_owned(),
        MessageKind::Prompt,
        Some("Subject".to_owned()),
        Some("req-9".to_owned()),
    )
    .await;
    assert_eq!(queue.len(), 1);
    retry_due(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        now_epoch_secs() + 3_600,
    )
    .await;
    assert!(queue.is_empty());
    let resent = outbox.drain();
    assert_eq!(resent[0].text, "retry me");
    assert_eq!(resent[0].title.as_deref(), Some("Subject"));
    assert_eq!(resent[0].kind, MessageKind::Prompt);
    // `Sent` events (mention gating bookkeeping) are interleaved; skip them.
    let mut next_event = || {
        std::iter::from_fn(|| internal_rx.try_recv().ok())
            .find(|ev| !matches!(ev, Internal::Sent { .. }))
    };
    assert!(matches!(
        next_event(),
        Some(Internal::PromptSent { request_id, .. }) if request_id == "req-9"
    ));

    // Exhausted retry window: a dead letter goes back to the core.
    transport
        .fail_next
        .store(10, std::sync::atomic::Ordering::SeqCst);
    send_or_enqueue(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        target,
        "lost".to_owned(),
        MessageKind::Reply,
        None,
        None,
    )
    .await;
    retry_due(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        now_epoch_secs() + 3_600,
    )
    .await;
    let Some(Internal::DeadLetter(dead)) = next_event() else {
        panic!("expected a dead letter");
    };
    let mut h = harness();
    h.connect().await;
    h.state.handle_internal(Internal::DeadLetter(dead)).await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::ReportOutboundDeadLetter { channel: ChannelKind::Matrix, target, .. } if target == DM
    )));
}

#[tokio::test]
async fn deliverables_upload_or_fall_back_to_text() {
    let (transport, mut outbox) = FakeTransport::new(ChannelKind::Matrix, caps());
    let tmp = TempDir::new().unwrap();
    let mut queue = OutboundQueue::with_path(tmp.path().join("q.jsonl"), 60, queue_chunker);
    let (internal_tx, _internal_rx) = mpsc::channel(8);
    let file_path = std::fs::canonicalize(tmp.path())
        .unwrap()
        .join("report.txt");
    std::fs::write(&file_path, b"report").unwrap();
    let file: DeliverableFile = serde_json::from_value(serde_json::json!({
        "id": "d-1",
        "path": file_path.to_string_lossy(),
        "filename": "report.txt",
        "mime_type": "text/plain",
        "size_bytes": 6,
        "kind": "document"
    }))
    .unwrap();
    let missing = DeliverableFile {
        path: "/nonexistent/hespa-missing.txt".to_owned(),
        ..file.clone()
    };
    send_deliverables(
        transport.as_ref(),
        &mut queue,
        &internal_tx,
        ChatTarget::chat(DM),
        vec![file, missing],
    )
    .await;
    let (chat, uploaded) = outbox.files.try_recv().unwrap();
    assert_eq!(chat, DM);
    assert_eq!(uploaded.bytes, b"report");
    let fallback = outbox.drain();
    assert!(fallback[0].text.contains("could not be uploaded"));
}

#[tokio::test]
async fn run_until_talks_to_a_daemon_end_to_end() {
    let (mut daemon, _bot, main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let mut cfg = base_config(&tmp);
    cfg.ws_url = daemon.url.clone();
    let (transport, mut outbox) = FakeTransport::new(ChannelKind::Matrix, caps());
    let (handle, events) = channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let core = tokio::spawn(run_until(cfg, transport, events, shutdown_rx));

    let hello = daemon
        .expect("hello", |f| matches!(f, ClientFrame::Hello { .. }))
        .await;
    let ClientFrame::Hello {
        client_name,
        features,
        ..
    } = hello
    else {
        unreachable!()
    };
    assert_eq!(client_name, "hespa-matrix");
    assert!(features.contains(&FEATURE_INTERACTIVE_PROMPTS.to_owned()));
    assert!(features.contains(&FEATURE_CHANNEL_DELIVERY.to_owned()));
    daemon
        .expect("list_sessions", |f| {
            matches!(f, ClientFrame::ListSessions { .. })
        })
        .await;

    assert!(handle.account("@hespa:example.org").await);
    assert!(handle.status(ChannelState::Connected, None).await);
    let report = daemon
        .expect("connected status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report } if report.state == ChannelState::Connected)
        })
        .await;
    assert!(matches!(
        report,
        ClientFrame::ReportChannelStatus { report } if report.account.as_deref() == Some("@hespa:example.org")
    ));

    assert!(handle.message(msg(DM, "ping")).await);
    let (session, text, untrusted) = daemon.expect_send_message().await;
    assert_eq!(
        (session, text.as_str(), untrusted),
        (main.id, "ping", false)
    );
    daemon.push(ServerFrame::Event {
        event: assistant_text(main.id, 1, "pong"),
    });
    let reply = outbox.next_containing("pong").await;
    assert_eq!(reply.chat, DM);

    assert!(
        handle
            .fatal(ChannelError::Config("bad credentials".to_owned()))
            .await
    );
    let result = tokio::time::timeout(Duration::from_secs(10), core)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ChannelError::Config(_))));
    let failed = daemon
        .expect("failed status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report } if report.state == ChannelState::Failed)
        })
        .await;
    assert!(matches!(
        failed,
        ClientFrame::ReportChannelStatus { report } if report.detail.as_deref().is_some_and(|d| d.contains("bad credentials"))
    ));
    drop(shutdown_tx);
    let _: FakeOutbox = outbox;
}

#[tokio::test]
async fn a_fatal_error_before_the_daemon_connection_is_still_reported() {
    let (mut daemon, _bot, _main) = FakeDaemon::start("coder").await;
    let tmp = TempDir::new().unwrap();
    let options = BridgeOptions {
        ws_url: daemon.url.clone(),
        data_dir: tmp.path().to_path_buf(),
        routes: Vec::new(),
        collect_debounce_ms: 0,
        voice: testkit::test_voice(None),
    };
    let cfg = CoreConfig::new(ChannelKind::Matrix, &options, "coder");
    let (transport, _outbox) = FakeTransport::new(ChannelKind::Matrix, caps());
    let (handle, events) = channel();
    // The transport fails and goes away before the core even started its daemon connection.
    assert!(
        handle
            .fatal(ChannelError::Config("bad homeserver".to_owned()))
            .await
    );
    drop(handle);
    let (_tx, rx) = watch::channel(false);
    let result = tokio::time::timeout(testkit::WAIT, run_until(cfg, transport, events, rx));
    let core = tokio::spawn(result);
    daemon
        .expect("failed status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.state == ChannelState::Failed
                    && report.detail.as_deref().is_some_and(|d| d.contains("bad homeserver")))
        })
        .await;
    let result = core
        .await
        .unwrap()
        .expect("the core stops once the failure is reported");
    assert!(matches!(result, Err(ChannelError::Config(ref m)) if m == "bad homeserver"));
}

#[tokio::test]
async fn first_reply_of_a_turn_quotes_the_user_message_where_it_helps() {
    let quoting = TransportCaps {
        quote_replies: true,
        ..caps()
    };
    let mut h = harness_with(quoting, |_| {});
    h.connect().await;
    let reply = |id: &str| InboundMessage {
        message_ref: Some(id.to_owned()),
        ..msg(GROUP, "question")
    };

    // Shared chat: the first reply quotes the question, later blocks and the result don't.
    h.inbound(reply("$q1")).await;
    h.state
        .handle_session_event(assistant_text(h.main.id, 1, "Part one."))
        .await;
    h.state
        .handle_session_event(assistant_text(h.main.id, 2, "Part two."))
        .await;
    h.state
        .handle_session_event(turn_complete(h.main.id, 3, None))
        .await;
    let quotes: Vec<Option<String>> = h.texts().into_iter().map(|t| t.1).collect();
    assert_eq!(quotes, vec![Some("$q1".to_owned()), None]);

    // Direct chat: no quote while the question is still the newest message …
    h.inbound(InboundMessage {
        message_ref: Some("$d1".to_owned()),
        ..msg(DM, "hi")
    })
    .await;
    h.state
        .handle_session_event(turn_complete(h.main.id, 4, Some("Hello.")))
        .await;
    assert_eq!(h.texts()[0].1, None);

    // … but once the user wrote again, the late reply says what it answers.
    h.inbound(InboundMessage {
        message_ref: Some("$d2".to_owned()),
        ..msg(DM, "first")
    })
    .await;
    h.inbound(InboundMessage {
        message_ref: Some("$d3".to_owned()),
        text: "/status".to_owned(),
        ..msg(DM, "")
    })
    .await;
    let _ = h.texts();
    h.state
        .handle_session_event(assistant_text(h.main.id, 5, "Answer to first."))
        .await;
    assert_eq!(h.texts()[0].1.as_deref(), Some("$d2"));

    // Transports without quoting never get a reply reference for plain chats.
    let mut plain = harness();
    plain.connect().await;
    plain.inbound(reply("$q9")).await;
    plain
        .state
        .handle_session_event(assistant_text(plain.main.id, 1, "Hi."))
        .await;
    assert_eq!(plain.texts()[0].1, None);

    // Only the first chunk of a long reply carries the quote.
    let (transport, mut outbox) = FakeTransport::new(ChannelKind::Matrix, quoting);
    let target = ChatTarget {
        chat: GROUP.to_owned(),
        reply_to: Some("$q1".to_owned()),
    };
    let chunks = vec!["a".to_owned(), "b".to_owned()];
    send_chunks(&*transport, &target, &chunks, MessageKind::Reply, None)
        .await
        .unwrap();
    let refs: Vec<Option<String>> = outbox.drain().into_iter().map(|m| m.reply_to).collect();
    assert_eq!(refs, vec![Some("$q1".to_owned()), None]);
}

#[tokio::test]
async fn replies_and_prompts_follow_the_origin_of_each_turn() {
    use super::testkit::{permission_request, turn_started};
    use hespa_proto::MessageOrigin;
    let dm = || Some(MessageOrigin::channel(ChannelKind::Matrix, DM));
    for mirror in [false, true] {
        let mut h = harness_with(caps(), |cfg| {
            let mut route = route_fixtures::route(ChannelKind::Matrix, DM, None, None, None, false);
            route.mirror = mirror;
            cfg.routes = vec![route];
        });
        h.connect().await;
        h.say(DM, "hello").await;
        let origins: Vec<_> = h
            .frames()
            .into_iter()
            .filter_map(|f| match f {
                ClientFrame::SendMessage { origin, .. } => Some(origin),
                _ => None,
            })
            .collect();
        assert_eq!(origins, vec![dm()]);
        let sid = h.main.id;
        h.state
            .handle_session_event(turn_started(sid, 1, dm()))
            .await;
        h.state
            .handle_session_event(assistant_text(sid, 2, "Hi!"))
            .await;
        assert_eq!(h.texts().len(), 1);

        // Continued from a local client: reply, prompt and result stay local.
        h.state
            .handle_session_event(turn_started(sid, 3, Some(MessageOrigin::Local)))
            .await;
        h.state
            .handle_session_event(assistant_text(sid, 4, "Local answer."))
            .await;
        h.state
            .handle_session_event(permission_request(sid, 5, "req-local"))
            .await;
        h.state
            .handle_session_event(turn_complete(sid, 6, Some("Local answer.")))
            .await;
        let local = h.texts();
        if mirror {
            assert!(local.iter().any(|t| t.2 == "Local answer."), "{local:?}");
            assert!(
                local.iter().any(|t| t.3 == MessageKind::Prompt),
                "{local:?}"
            );
        } else {
            assert!(local.is_empty(), "{local:?}");
            // The chat cannot answer a prompt it never saw.
            h.say(DM, "allow").await;
            assert!(
                !h.frames()
                    .iter()
                    .any(|f| matches!(f, ClientFrame::RespondPermission { .. }))
            );
            let _ = h.texts();
        }

        // Missed events after a reconnect and pending prompts follow the same rule.
        h.state
            .handle_server_frame(ServerFrame::Replay {
                session_id: sid,
                events: vec![
                    turn_started(sid, 7, Some(MessageOrigin::Local)),
                    assistant_text(sid, 8, "Missed local."),
                ],
                pending_permissions: Vec::new(),
                window: None,
            })
            .await;
        assert_eq!(h.texts().len(), usize::from(mirror));

        // The chat writes again: replies come back.
        h.state
            .handle_session_event(turn_started(sid, 9, dm()))
            .await;
        h.state
            .handle_session_event(assistant_text(sid, 10, "Back."))
            .await;
        assert_eq!(h.texts().len(), 1);
    }
}

#[tokio::test]
async fn a_chat_turn_keeps_its_chat_when_a_local_message_is_queued_behind_it() {
    use super::testkit::{permission_request, turn_started, user_message};
    use hespa_proto::MessageOrigin;
    let dm = || Some(MessageOrigin::channel(ChannelKind::Matrix, DM));
    let mut h = harness();
    h.connect().await;
    h.say(DM, "run the tests").await;
    let _ = h.frames();
    let sid = h.main.id;
    h.state
        .handle_session_event(user_message(sid, 1, dm()))
        .await;
    h.state
        .handle_session_event(turn_started(sid, 2, dm()))
        .await;
    h.state
        .handle_session_event(assistant_text(sid, 3, "Running them now."))
        .await;
    // A local message is queued behind the running chat turn.
    h.state
        .handle_session_event(user_message(sid, 4, Some(MessageOrigin::Local)))
        .await;
    h.state
        .handle_session_event(assistant_text(sid, 5, "Two failures."))
        .await;
    h.state
        .handle_session_event(permission_request(sid, 6, "req-dm"))
        .await;
    h.state
        .handle_session_event(assistant_text(sid, 7, "Fixed, all green."))
        .await;
    h.state
        .handle_session_event(turn_complete(sid, 8, Some("Fixed, all green.")))
        .await;
    let texts = h.texts();
    assert!(texts.iter().all(|t| t.0 == DM), "{texts:?}");
    let joined: Vec<&str> = texts.iter().map(|t| t.2.as_str()).collect();
    for part in [
        "Running them now.",
        "Two failures.",
        "cargo test",
        "Fixed, all green.",
    ] {
        assert!(
            joined.iter().any(|t| t.contains(part)),
            "{part}: {joined:?}"
        );
    }

    // The queued local message's own turn stays local.
    h.state
        .handle_session_event(turn_started(sid, 9, Some(MessageOrigin::Local)))
        .await;
    h.state
        .handle_session_event(assistant_text(sid, 10, "Local answer."))
        .await;
    h.state
        .handle_session_event(turn_complete(sid, 11, Some("Local answer.")))
        .await;
    assert!(h.texts().is_empty());
}

// ---------------------------------------------------------------- mention gating

/// A group message from Alice that does not address the bot.
fn chatter(chat: &str, text: &str) -> InboundMessage {
    InboundMessage {
        addressed: false,
        ..msg(chat, text)
    }
}

#[tokio::test]
async fn group_messages_must_address_the_bot_unless_a_route_opts_out() {
    let mut h = harness();
    h.connect().await;
    let _ = h.frames();

    // Plain group chatter is ignored; DMs are never gated.
    h.inbound(chatter(GROUP, "lunch at noon?")).await;
    assert!(sent_messages(&h.frames()).is_empty());
    h.inbound(chatter(DM, "direct question")).await;
    assert_eq!(sent_messages(&h.frames()).len(), 1);

    // A mention (set by the transport), an `@bot` prefix or a reply to one of the
    // bridge's messages addresses it.
    h.inbound(msg(GROUP, "mentioned")).await;
    h.inbound(chatter(GROUP, "@coder prefixed")).await;
    h.state
        .handle_internal(Internal::Sent {
            message_ref: "$bot-reply".to_owned(),
        })
        .await;
    h.inbound(InboundMessage {
        reply_to_ref: Some("$bot-reply".to_owned()),
        ..chatter(GROUP, "a reply to the bot")
    })
    .await;
    h.inbound(InboundMessage {
        reply_to_ref: Some("$someone-else".to_owned()),
        ..chatter(GROUP, "a reply to a human")
    })
    .await;
    let texts: Vec<String> = sent_messages(&h.frames())
        .into_iter()
        .map(|(_, t, _)| t)
        .collect();
    assert_eq!(texts, ["mentioned", "prefixed", "a reply to the bot"]);

    // Commands still work in groups without a mention.
    while h.out_rx.try_recv().is_ok() {}
    h.inbound(chatter(GROUP, "/help")).await;
    assert!(
        std::iter::from_fn(|| h.out_rx.try_recv().ok())
            .any(|job| matches!(job, OutJob::Text { ref target, .. } if target.chat == GROUP))
    );

    // `require_mention = false` lets every group message through.
    let mut h = harness_with(caps(), |cfg| {
        cfg.routes = vec![ChannelRoute {
            require_mention: Some(false),
            ..route_fixtures::route(ChannelKind::Matrix, GROUP, None, None, None, false)
        }];
    });
    h.connect().await;
    let _ = h.frames();
    h.inbound(chatter(GROUP, "lunch at noon?")).await;
    assert_eq!(sent_messages(&h.frames()).len(), 1);
}

#[tokio::test]
async fn group_prompts_take_unaddressed_answers_only_from_the_person_talking_to_the_bot() {
    let mut h = harness();
    h.connect().await;
    h.say(GROUP, "run the tests").await;
    h.frames();
    h.state
        .handle_session_event(bash_event(h.main.id, 1, "req-1", false))
        .await;
    h.texts();
    let responded = |frames: &[ClientFrame]| {
        frames
            .iter()
            .any(|f| matches!(f, ClientFrame::RespondPermission { .. }))
    };

    // Another member's unaddressed message is ordinary group chatter.
    h.inbound(InboundMessage {
        sender: Some("@bob:example.org".to_owned()),
        ..chatter(GROUP, "allow")
    })
    .await;
    assert!(!responded(&h.frames()));

    // The person who asked can answer without mentioning the bot.
    h.inbound(chatter(GROUP, "allow")).await;
    assert!(h.frames().iter().any(|f| matches!(
        f,
        ClientFrame::RespondPermission { request_id, behavior: PermissionBehavior::AllowOnce, .. }
            if request_id == "req-1"
    )));
}

/// A second chat writing to the same session while a turn of the first chat runs (or is
/// queued) took over the reply target: the first chat's answer went nowhere.
#[tokio::test]
async fn a_turn_answers_its_own_chat_when_another_chat_writes_meanwhile() {
    use super::testkit::{permission_request, turn_started, user_message};
    use hespa_proto::MessageOrigin;
    let dm = || Some(MessageOrigin::channel(ChannelKind::Matrix, DM));
    let group = || Some(MessageOrigin::channel(ChannelKind::Matrix, GROUP));
    let mut h = harness();
    h.connect().await;
    h.say(DM, "run the tests").await;
    let sid = h.main.id;
    h.state
        .handle_session_event(user_message(sid, 1, dm()))
        .await;
    h.state
        .handle_session_event(turn_started(sid, 2, dm()))
        .await;
    // The group writes to the same session while the DM's turn runs.
    h.say(GROUP, "also update the docs").await;
    let sent = sent_messages(&h.frames());
    assert!(sent.iter().all(|(s, _, _)| *s == sid), "{sent:?}");
    h.state
        .handle_session_event(user_message(sid, 3, group()))
        .await;
    h.state
        .handle_session_event(assistant_text(sid, 4, "Two failures."))
        .await;
    h.state
        .handle_session_event(permission_request(sid, 5, "req-dm"))
        .await;
    h.state
        .handle_session_event(turn_complete(sid, 6, Some("Two failures.")))
        .await;
    let texts = h.texts();
    assert!(!texts.is_empty());
    assert!(texts.iter().all(|t| t.0 == DM), "{texts:?}");

    // The group's queued message gets its own turn, answered in the group.
    h.state
        .handle_session_event(turn_started(sid, 7, group()))
        .await;
    h.state
        .handle_session_event(assistant_text(sid, 8, "Docs updated."))
        .await;
    let texts = h.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert_eq!(texts[0].0, GROUP);
}

/// `mirror = true` reaches every mirroring chat paired with the session, not only the
/// chat that wrote last; non-mirroring chats only get the replies of their own turns.
#[tokio::test]
async fn mirrored_replies_reach_every_paired_mirroring_chat() {
    use super::testkit::{turn_started, user_message};
    use hespa_proto::MessageOrigin;
    let mut h = harness_with(caps(), |cfg| {
        cfg.routes = [DM, GROUP, "other-1"]
            .into_iter()
            .map(|chat| {
                let mut route =
                    route_fixtures::route(ChannelKind::Matrix, chat, None, None, None, false);
                route.mirror = chat != "other-1";
                route
            })
            .collect();
    });
    h.connect().await;
    let sid = h.main.id;
    let from = |chat: &str| Some(MessageOrigin::channel(ChannelKind::Matrix, chat));
    // All three chats wrote to the session; the group wrote last.
    h.state
        .handle_session_event(user_message(sid, 1, from("other-1")))
        .await;
    h.state
        .handle_session_event(user_message(sid, 2, from(DM)))
        .await;
    h.state
        .handle_session_event(user_message(sid, 3, from(GROUP)))
        .await;
    let _ = h.texts();

    // A turn from a local client: both mirroring chats get the reply, once each.
    h.state
        .handle_session_event(turn_started(sid, 4, Some(MessageOrigin::Local)))
        .await;
    h.state
        .handle_session_event(assistant_text(sid, 5, "Local answer."))
        .await;
    let mut chats: Vec<String> = h
        .texts()
        .into_iter()
        .filter(|t| t.2 == "Local answer.")
        .map(|t| t.0)
        .collect();
    chats.sort();
    assert_eq!(chats, vec![DM.to_owned(), GROUP.to_owned()]);

    // A turn from the non-mirroring chat: it gets its reply, the mirrors get a copy.
    h.state
        .handle_session_event(turn_started(sid, 6, from("other-1")))
        .await;
    h.state
        .handle_session_event(assistant_text(sid, 7, "Answer."))
        .await;
    let mut chats: Vec<String> = h
        .texts()
        .into_iter()
        .filter(|t| t.2 == "Answer.")
        .map(|t| t.0)
        .collect();
    chats.sort();
    assert_eq!(
        chats,
        vec![DM.to_owned(), GROUP.to_owned(), "other-1".to_owned()]
    );
}
