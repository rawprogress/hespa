//! Daemon flow tests for interactive prompts against a fake `claude` that replays the
//! recorded Claude Code 2.1.340 `can_use_tool` requests and logs Hespa's exact replies.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hespa_engine::claude::ClaudeEngineFactory;
use hespa_proto::{
    Attachment, AuthMode, ClientFrame, CreateBotSpec, EngineKind, EventPayload,
    FEATURE_INTERACTIVE_PROMPTS, InboxMode, PROTOCOL_VERSION, PermissionBehavior, PermissionMode,
    ReasoningEffort, ServerFrame,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::db::Store;
use crate::manager::SessionManager;
use crate::server::build_router;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const FIXTURE: &str =
    include_str!("../../hespa-engine/tests/fixtures/claude_2_1_340_interactive_prompts.jsonl");

fn fixture_line(needle: &str) -> &'static str {
    FIXTURE
        .lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("fixture line `{needle}` missing"))
}

/// Writes a fake `claude`: the n-th user message replays `requests[n]` (plus an optional
/// follow-up line); every `control_response` is appended to `responses.log` and ends the turn.
fn write_fake_claude(dir: &Path, turns: &[(&str, Option<&str>)]) -> String {
    let log = dir.join("responses.log");
    let mut script =
        String::from("#!/bin/sh\nn=0\nwhile IFS= read -r line; do\n  case \"$line\" in\n");
    script.push_str(&format!(
        "    *'\"control_response\"'*) printf '%s\\n' \"$line\" >> '{}'\n      echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":1,\"result\":\"ok\"}}' ;;\n",
        log.display()
    ));
    script.push_str("    *'\"type\":\"user\"'*) n=$((n+1))\n      case $n in\n");
    for (i, (req, follow)) in turns.iter().enumerate() {
        let req_file = dir.join(format!("req{i}.json"));
        std::fs::write(&req_file, format!("{req}\n")).unwrap();
        script.push_str(&format!("        {}) cat '{}'", i + 1, req_file.display()));
        if let Some(follow) = follow {
            let f = dir.join(format!("follow{i}.json"));
            std::fs::write(&f, format!("{follow}\n")).unwrap();
            script.push_str(&format!(
                "; sleep 0.3; cat '{}'; echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":1,\"result\":\"cancelled\"}}'",
                f.display()
            ));
        }
        script.push_str(" ;;\n");
    }
    script.push_str("      esac ;;\n  esac\ndone\n");
    let path = dir.join("fake-claude");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

async fn send(ws: &mut Ws, frame: &ClientFrame) {
    let txt = serde_json::to_string(frame).unwrap();
    ws.send(Message::Text(txt.into())).await.unwrap();
}

async fn recv(ws: &mut Ws) -> ServerFrame {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out waiting for a server frame");
        match msg {
            Some(Ok(Message::Text(txt))) => {
                let frame: ServerFrame = serde_json::from_str(txt.as_str()).unwrap();
                if !matches!(frame, ServerFrame::UpdateStatus { .. }) {
                    return frame;
                }
            }
            Some(Ok(_)) => {}
            other => panic!("websocket closed unexpectedly: {other:?}"),
        }
    }
}

async fn connect(url: &str, features: Vec<String>) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    send(
        &mut ws,
        &ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "prompt-test".to_owned(),
            client_version: "0.0.0".to_owned(),
            features,
        },
    )
    .await;
    assert!(matches!(recv(&mut ws).await, ServerFrame::HelloAck { .. }));
    ws
}

/// Waits for an event matching `pick`, returning its value.
async fn wait_event<T>(ws: &mut Ws, mut pick: impl FnMut(&EventPayload) -> Option<T>) -> T {
    loop {
        if let ServerFrame::Event { event } = recv(ws).await
            && let Some(found) = pick(&event.payload)
        {
            return found;
        }
    }
}

async fn wait_turn_complete(ws: &mut Ws) {
    wait_event(ws, |p| {
        matches!(p, EventPayload::TurnComplete { .. }).then_some(())
    })
    .await;
}

fn read_responses(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("responses.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

struct Harness {
    _tmp: tempfile::TempDir,
    dir: std::path::PathBuf,
    url: String,
    session_id: Uuid,
    mgr: Arc<SessionManager>,
    server: tokio::task::JoinHandle<()>,
}

async fn harness(turns: &[(&str, Option<&str>)]) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let fake = write_fake_claude(&dir, turns);
    let store = Arc::new(Store::open(&dir.join("data")).unwrap());
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(ClaudeEngineFactory::new(fake, None)),
        Some("2.1.340 (fake)".to_owned()),
        "test-host".to_owned(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_router(Arc::clone(&mgr));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let url = format!("ws://{addr}/ws");
    let mut ws = connect(&url, Vec::new()).await;
    send(
        &mut ws,
        &ClientFrame::CreateBot {
            spec: CreateBotSpec {
                acp: None,
                name: "asker".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: dir.join("ws").to_string_lossy().into_owned(),
                persona: String::new(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::Manual,
            },
        },
    )
    .await;
    let session_id = match recv(&mut ws).await {
        ServerFrame::BotCreated { main_session, .. } => main_session.id,
        other => panic!("unexpected frame: {other:?}"),
    };
    Harness {
        _tmp: tmp,
        dir,
        url,
        session_id,
        mgr,
        server,
    }
}

async fn subscribed_client(h: &Harness, features: Vec<String>) -> Ws {
    let mut ws = connect(&h.url, features).await;
    send(
        &mut ws,
        &ClientFrame::Subscribe {
            session_id: h.session_id,
            after_seq: 0,
            tail: None,
        },
    )
    .await;
    assert!(matches!(recv(&mut ws).await, ServerFrame::Replay { .. }));
    ws
}

async fn send_prompt(ws: &mut Ws, session_id: Uuid, text: &str) {
    send(
        ws,
        &ClientFrame::SendMessage {
            session_id,
            delivery_id: Uuid::new_v4(),
            text: text.to_owned(),
            mode: InboxMode::Queue,
            attachments: Vec::new(),
            untrusted: false,
            origin: None,
        },
    )
    .await;
}

async fn wait_request(ws: &mut Ws) -> (String, String, Value) {
    wait_event(ws, |p| match p {
        EventPayload::PermissionRequest {
            request_id,
            tool_name,
            input,
            ..
        } => Some((request_id.clone(), tool_name.clone(), input.clone())),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn question_answer_and_plan_review_reach_claude_in_its_wire_format() {
    let h = harness(&[
        (fixture_line("\"AskUserQuestion\",\"display_name\""), None),
        (fixture_line("\"ExitPlanMode\",\"display_name\""), None),
        (fixture_line("\"ExitPlanMode\",\"display_name\""), None),
    ])
    .await;
    let mut ws = subscribed_client(&h, vec![FEATURE_INTERACTIVE_PROMPTS.to_owned()]).await;

    // E1: question -> answer -> allow with `answers` merged into the input.
    send_prompt(&mut ws, h.session_id, "ask me").await;
    let (rid, tool, input) = wait_request(&mut ws).await;
    assert_eq!(tool, "AskUserQuestion");

    // Bad answers are rejected without answering the engine.
    let mut answers = BTreeMap::new();
    answers.insert("Which color?".to_owned(), "Red".to_owned());
    let err = h
        .mgr
        .answer_question(h.session_id, &rid, answers.clone())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("missing answer"), "{err}");

    answers.insert("Which toppings?".to_owned(), "Cheese, Ham".to_owned());
    send(
        &mut ws,
        &ClientFrame::AnswerQuestion {
            session_id: h.session_id,
            request_id: rid.clone(),
            answers,
        },
    )
    .await;
    wait_turn_complete(&mut ws).await;

    let mut expected_input = input.clone();
    expected_input["answers"] = json!({"Which color?": "Red", "Which toppings?": "Cheese, Ham"});
    assert_eq!(
        read_responses(&h.dir)[0],
        json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": rid,
                "response": {"behavior": "allow", "updatedInput": expected_input}
            }
        })
    );

    // E2: plan approval with auto-accept edits.
    send_prompt(&mut ws, h.session_id, "plan it").await;
    let (rid, tool, input) = wait_request(&mut ws).await;
    assert_eq!(tool, "ExitPlanMode");
    send(
        &mut ws,
        &ClientFrame::RespondPermission {
            session_id: h.session_id,
            request_id: rid.clone(),
            behavior: PermissionBehavior::AllowAlways,
        },
    )
    .await;
    wait_turn_complete(&mut ws).await;
    assert_eq!(
        read_responses(&h.dir)[1]["response"]["response"],
        json!({
            "behavior": "allow",
            "updatedInput": input,
            "updatedPermissions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]
        })
    );

    // E2: keep planning with feedback.
    send_prompt(&mut ws, h.session_id, "plan again").await;
    let (rid, _, _) = wait_request(&mut ws).await;
    send(
        &mut ws,
        &ClientFrame::RespondPermission {
            session_id: h.session_id,
            request_id: rid,
            behavior: PermissionBehavior::Reject {
                reason: Some("Add tests first.".to_owned()),
            },
        },
    )
    .await;
    wait_turn_complete(&mut ws).await;
    assert_eq!(
        read_responses(&h.dir)[2]["response"]["response"],
        json!({"behavior": "deny", "message": "Add tests first."})
    );
    h.server.abort();
}

#[tokio::test]
async fn allow_always_passes_claude_suggestions_through() {
    let bash = fixture_line("ebcdaff9-90fa-45aa-8d68-9d24cc377a2f");
    let h = harness(&[(bash, None)]).await;
    let mut ws = subscribed_client(&h, vec![FEATURE_INTERACTIVE_PROMPTS.to_owned()]).await;
    send_prompt(&mut ws, h.session_id, "mkdir").await;
    let (rid, _, input) = wait_request(&mut ws).await;
    send(
        &mut ws,
        &ClientFrame::RespondPermission {
            session_id: h.session_id,
            request_id: rid,
            behavior: PermissionBehavior::AllowAlways,
        },
    )
    .await;
    wait_turn_complete(&mut ws).await;
    let recorded: Value = serde_json::from_str(bash).unwrap();
    assert_eq!(
        read_responses(&h.dir)[0]["response"]["response"],
        json!({
            "behavior": "allow",
            "updatedInput": input,
            "updatedPermissions": recorded["request"]["permission_suggestions"]
        })
    );
    h.server.abort();
}

#[tokio::test]
async fn engine_cancel_retires_the_prompt_and_is_gated_by_feature() {
    let h = harness(&[(
        fixture_line("17776a10-a28b-490c-a446-2ec41468804a\",\"request\""),
        Some(fixture_line("control_cancel_request")),
    )])
    .await;
    let mut modern = subscribed_client(&h, vec![FEATURE_INTERACTIVE_PROMPTS.to_owned()]).await;
    let mut legacy = subscribed_client(&h, Vec::new()).await;
    send_prompt(&mut modern, h.session_id, "mkdir").await;

    let cancelled = wait_event(&mut modern, |p| match p {
        EventPayload::PermissionCancelled { request_id, .. } => Some(request_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(cancelled, "17776a10-a28b-490c-a446-2ec41468804a");
    wait_turn_complete(&mut modern).await;

    // The prompt can no longer be answered and nothing was sent to the engine.
    let (_, pending) = h.mgr.replay(h.session_id, 0).await.unwrap();
    assert!(pending.is_empty());
    assert!(
        h.mgr
            .respond_permission(h.session_id, &cancelled, PermissionBehavior::AllowOnce)
            .await
            .is_err()
    );
    assert!(read_responses(&h.dir).is_empty());

    // A client without the feature saw the request and the turn end, never the cancel.
    let mut saw_cancel = false;
    loop {
        if let ServerFrame::Event { event } = recv(&mut legacy).await {
            match event.payload {
                EventPayload::PermissionCancelled { .. } => saw_cancel = true,
                EventPayload::TurnComplete { .. } => break,
                _ => {}
            }
        }
    }
    assert!(!saw_cancel);
    // ...and its replay omits it too.
    send(
        &mut legacy,
        &ClientFrame::Subscribe {
            session_id: h.session_id,
            after_seq: 0,
            tail: None,
        },
    )
    .await;
    let events = loop {
        if let ServerFrame::Replay { events, .. } = recv(&mut legacy).await {
            break events;
        }
    };
    assert!(
        events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::PermissionRequest { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::PermissionCancelled { .. }))
    );
    h.server.abort();
}

#[tokio::test]
async fn unattended_turns_auto_answer_questions_but_keep_plan_reviews_waiting() {
    let h = harness(&[
        (fixture_line("\"AskUserQuestion\",\"display_name\""), None),
        (fixture_line("\"ExitPlanMode\",\"display_name\""), None),
    ])
    .await;
    let mut ws = subscribed_client(&h, vec![FEATURE_INTERACTIVE_PROMPTS.to_owned()]).await;

    // An internal origin (jobs, Kanban, goals, `/v1`, MCP delegation) has nobody to ask.
    h.mgr
        .dispatch_internal_turn(h.session_id, "nightly job".to_owned())
        .await
        .unwrap();
    let notice = wait_event(&mut ws, |p| match p {
        EventPayload::SystemNotice { message } if message.contains("No user is attached") => {
            Some(message.clone())
        }
        _ => None,
    })
    .await;
    assert!(notice.contains("Which color?"), "{notice}");
    wait_turn_complete(&mut ws).await;
    let responses = read_responses(&h.dir);
    assert_eq!(
        responses[0]["response"]["response"],
        json!({"behavior": "deny", "message": crate::manager::UNATTENDED_QUESTION_REPLY})
    );
    let (_, pending) = h.mgr.replay(h.session_id, 0).await.unwrap();
    assert!(pending.is_empty());
    let history = h.mgr.replay(h.session_id, 0).await.unwrap().0;
    assert!(history.iter().any(|e| matches!(
        &e.payload,
        EventPayload::PermissionDecision { behavior: PermissionBehavior::Reject { reason: Some(r) }, .. }
            if r == crate::manager::UNATTENDED_QUESTION_REPLY
    )));

    // A plan review in an unattended turn still waits for the operator.
    h.mgr
        .dispatch_internal_turn(h.session_id, "plan job".to_owned())
        .await
        .unwrap();
    let (rid, tool, _) = wait_request(&mut ws).await;
    assert_eq!(tool, "ExitPlanMode");
    let (_, pending) = h.mgr.replay(h.session_id, 0).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(read_responses(&h.dir).len(), 1);
    h.mgr
        .respond_permission(h.session_id, &rid, PermissionBehavior::AllowOnce)
        .await
        .unwrap();
    wait_turn_complete(&mut ws).await;
    h.server.abort();
}

#[tokio::test]
async fn notification_action_token_answers_the_pending_permission_once() {
    let bash = fixture_line("ebcdaff9-90fa-45aa-8d68-9d24cc377a2f");
    let h = harness(&[(bash, None)]).await;
    let mut ws = subscribed_client(&h, vec![FEATURE_INTERACTIVE_PROMPTS.to_owned()]).await;
    send_prompt(&mut ws, h.session_id, "mkdir").await;
    let (rid, _, input) = wait_request(&mut ws).await;

    let deny = h.mgr.remote().issue_action(
        h.session_id,
        &rid,
        crate::remote::action::ActionDecision::Deny,
    );
    let allow = h.mgr.remote().issue_action(
        h.session_id,
        &rid,
        crate::remote::action::ActionDecision::Allow,
    );
    let base = h.url.replace("ws://", "http://").replace("/ws", "");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = client
        .post(format!("{base}/push/action/{allow}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["decision"], "allow");
    wait_turn_complete(&mut ws).await;
    assert_eq!(
        read_responses(&h.dir)[0]["response"]["response"],
        json!({"behavior": "allow", "updatedInput": input})
    );

    // The other button of the same notification no longer finds a pending prompt.
    let late = client
        .post(format!("{base}/push/action/{deny}"))
        .send()
        .await
        .unwrap();
    assert_eq!(late.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(read_responses(&h.dir).len(), 1);
    h.server.abort();
}

/// Composer audio attachments (TUI `/attach`, Web upload) are transcribed by the shared
/// voice module; channel downloads under `<data_dir>/media/` are left to the bridges.
#[tokio::test]
async fn composer_audio_attachments_are_transcribed_into_the_message() {
    let h = harness(&[]).await;
    let stt = h.dir.join("stt.sh");
    std::fs::write(
        &stt,
        "#!/bin/sh\ncase \"$1\" in *broken*) echo 'decoder exploded' >&2; exit 2;; esac\necho 'ship the release notes'\n",
    )
    .unwrap();
    std::fs::set_permissions(&stt, std::fs::Permissions::from_mode(0o755)).unwrap();
    hespa_voice::install(hespa_voice::Transcriber::new(hespa_proto::VoiceConfig {
        command: Some(stt.display().to_string()),
        ..hespa_proto::VoiceConfig::default()
    }));

    let file = |path: &Path, media_type: &str| Attachment::File {
        path: path.display().to_string(),
        filename: path.file_name().unwrap().to_string_lossy().into_owned(),
        media_type: media_type.to_owned(),
        size_bytes: 4,
    };
    let memo = h.dir.join("memo.m4a");
    let broken = h.dir.join("broken.ogg");
    let channel_dir = h.dir.join("data").join("media").join("tg-1");
    std::fs::create_dir_all(&channel_dir).unwrap();
    let from_channel = channel_dir.join("voice.ogg");
    let image = h.dir.join("shot.png");
    for p in [&memo, &broken, &from_channel, &image] {
        std::fs::write(p, b"data").unwrap();
    }

    let (text, kept) = h
        .mgr
        .transcribe_composer_audio(
            h.session_id,
            "summary please".to_owned(),
            vec![
                file(&memo, "audio/mp4"),
                Attachment::Image {
                    path: image.display().to_string(),
                    media_type: "image/png".to_owned(),
                },
                file(&from_channel, "audio/ogg"),
                file(&broken, "audio/ogg"),
            ],
        )
        .await;
    hespa_voice::install(hespa_voice::Transcriber::default());

    assert_eq!(text, "summary please\n\nship the release notes");
    let kept_paths: Vec<&str> = kept.iter().map(Attachment::path).collect();
    assert_eq!(kept_paths.len(), 3, "{kept_paths:?}");
    assert!(!kept_paths.contains(&memo.to_str().unwrap()));
    assert!(kept_paths.contains(&from_channel.to_str().unwrap()));
    assert!(kept_paths.contains(&broken.to_str().unwrap()));

    let notices: Vec<String> = h
        .mgr
        .store
        .replay_events(h.session_id, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.payload {
            EventPayload::SystemNotice { message } => Some(message),
            _ => None,
        })
        .collect();
    assert!(
        notices
            .iter()
            .any(|m| m.contains("broken.ogg") && m.contains("decoder exploded")),
        "{notices:?}"
    );
    h.server.abort();
}
