//! Open-time measurement for long transcripts (run with `--ignored --nocapture`).

use super::*;
use std::time::Instant;

/// A synthetic history shaped like real coding turns (10 events per turn).
pub(super) fn synthetic_history(sid: Uuid, events: i64) -> Vec<SessionEvent> {
    let mut out = Vec::with_capacity(usize::try_from(events).unwrap_or(0));
    let mut seq = 0;
    let mut turn = 0;
    let push = |out: &mut Vec<SessionEvent>, seq: &mut i64, payload| {
        *seq += 1;
        out.push(task_ev(*seq, sid, payload));
    };
    while seq < events {
        turn += 1;
        push(
            &mut out,
            &mut seq,
            EventPayload::UserMessage {
                delivery_id: Uuid::new_v4(),
                text: format!(
                    "Request {turn}: fix the failing test in module {}",
                    turn % 37
                ),
                attachments: Vec::new(),
                steered: false,
                origin: None,
            },
        );
        push(
            &mut out,
            &mut seq,
            EventPayload::AssistantThinking {
                text: "Let me inspect the module first. ".repeat(6),
                duration_ms: Some(1200),
            },
        );
        for t in 0..3 {
            let id = format!("toolu_{turn}_{t}");
            push(
                &mut out,
                &mut seq,
                EventPayload::ToolCall {
                    tool_use_id: id.clone(),
                    tool_name: "Read".to_owned(),
                    input: json!({"file_path": format!("src/mod_{}/file_{t}.rs", turn % 37)}),
                },
            );
            push(
                &mut out,
                &mut seq,
                EventPayload::ToolResult {
                    tool_use_id: id,
                    content: "fn example() {\n    let x = 1;\n}\n".repeat(8),
                    is_error: false,
                },
            );
        }
        push(
            &mut out,
            &mut seq,
            EventPayload::AssistantText {
                text: format!(
                    "Turn {turn} done. I updated **module {}**:\n\n- fixed the off-by-one\n- added a regression test\n\n```rust\nassert_eq!(f(1), 2);\n```\n",
                    turn % 37
                ),
                thinking_duration_ms: None,
            },
        );
        push(
            &mut out,
            &mut seq,
            EventPayload::TurnComplete {
                usage: TurnUsage {
                    input_tokens: 1200,
                    output_tokens: 300,
                    duration_ms: 4200,
                    ..TurnUsage::default()
                },
                is_error: false,
                result_text: None,
            },
        );
    }
    out
}

fn open_ms(events: Vec<SessionEvent>, window: Option<hespa_proto::ReplayWindow>) -> (u128, u128) {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.remove(&sid);
    let events: Vec<SessionEvent> = events
        .into_iter()
        .map(|mut e| {
            e.session_id = sid;
            e
        })
        .collect();
    let t0 = Instant::now();
    state.apply_server_frame(hespa_proto::ServerFrame::Replay {
        session_id: sid,
        events,
        pending_permissions: Vec::new(),
        window,
    });
    let applied = t0.elapsed().as_millis();
    let _ = render_rows(160, 48, &state);
    (applied, t0.elapsed().as_millis())
}

#[test]
#[ignore = "timing report, run manually"]
fn open_time_for_long_sessions() {
    let sid = Uuid::new_v4();
    let full = synthetic_history(sid, 20_000);
    let tail: Vec<SessionEvent> = full[full.len() - 400..].to_vec();
    let window = hespa_proto::ReplayWindow {
        start_seq: tail[0].seq,
        has_older: true,
        reset: true,
        context: Vec::new(),
    };
    let (a_full, r_full) = open_ms(full, None);
    let (a_tail, r_tail) = open_ms(tail, Some(window));
    println!("TUI open 20k events: apply {a_full} ms, apply+first render {r_full} ms");
    println!("TUI open 400-event tail: apply {a_tail} ms, apply+first render {r_tail} ms");
}
