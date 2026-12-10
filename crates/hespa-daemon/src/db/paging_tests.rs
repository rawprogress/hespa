//! Tail windows, older and newer pages and windows around a seq of the durable event log
//! (`subscribe.tail`, `load_older_events`, `load_newer_events`, `load_events_around`).

use std::sync::Arc;

use hespa_proto::{
    AuthMode, CreateBotSpec, EngineKind, EventPayload, PermissionMode, ReasoningEffort,
};
use uuid::Uuid;

use super::Store;

fn store_with_session() -> (tempfile::TempDir, Store, Uuid, Uuid) {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "pager".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    (tmp, store, bot.id, main.id)
}

fn user(text: &str) -> EventPayload {
    EventPayload::UserMessage {
        delivery_id: Uuid::new_v4(),
        text: text.to_owned(),
        attachments: Vec::new(),
        steered: false,
        origin: None,
    }
}

fn reply(text: &str) -> EventPayload {
    EventPayload::AssistantText {
        text: text.to_owned(),
        thinking_duration_ms: None,
    }
}

fn init(model: &str) -> EventPayload {
    EventPayload::SessionInit {
        model: model.to_owned(),
        claude_code_version: "1".to_owned(),
        permission_mode: "default".to_owned(),
        api_key_source: "none".to_owned(),
        tools: Vec::new(),
        mcp_servers: Vec::new(),
        slash_commands: Vec::new(),
    }
}

/// Appends `turns` turns of one user message plus `replies` replies each (seqs from 1).
fn append_turns(store: &Store, bot: Uuid, sid: Uuid, turns: usize, replies: usize) {
    for t in 0..turns {
        store
            .append_event(sid, bot, user(&format!("q{t}")))
            .unwrap();
        for r in 0..replies {
            store
                .append_event(sid, bot, reply(&format!("a{t}.{r}")))
                .unwrap();
        }
    }
}

fn seqs(events: &[hespa_proto::SessionEvent]) -> Vec<i64> {
    events.iter().map(|e| e.seq).collect()
}

#[test]
fn empty_session_has_an_empty_window_and_no_pages() {
    let (_tmp, store, _bot, sid) = store_with_session();
    let w = store.tail_events(sid, 0, 50).unwrap();
    assert!(w.events.is_empty());
    assert_eq!((w.start_seq, w.has_older, w.reset), (1, false, false));
    assert!(w.context.is_empty());

    let (events, has_older) = store.events_before(sid, 1, 50, None).unwrap();
    assert!(events.is_empty() && !has_older);
    // An unknown session behaves like an empty one.
    let w = store.tail_events(Uuid::new_v4(), 0, 50).unwrap();
    assert!(w.events.is_empty() && !w.has_older);
}

#[test]
fn short_history_fits_the_window_completely() {
    let (_tmp, store, bot, sid) = store_with_session();
    append_turns(&store, bot, sid, 2, 2); // seqs 1..=6
    let w = store.tail_events(sid, 0, 6).unwrap();
    assert_eq!(seqs(&w.events), vec![1, 2, 3, 4, 5, 6]);
    assert_eq!((w.start_seq, w.has_older, w.reset), (1, false, false));
    // Exactly `tail` events: still complete.
    let w = store.tail_events(sid, 0, 100).unwrap();
    assert_eq!(w.events.len(), 6);
}

#[test]
fn tail_window_widens_back_to_the_start_of_its_turn() {
    let (_tmp, store, bot, sid) = store_with_session();
    store.append_event(sid, bot, init("model-a")).unwrap(); // seq 1
    append_turns(&store, bot, sid, 10, 4); // seqs 2..=51, turns start at 2, 7, …, 47
    let w = store.tail_events(sid, 0, 3).unwrap();
    // The newest 3 events are 49..=51; their turn started at 47.
    assert_eq!(seqs(&w.events), vec![47, 48, 49, 50, 51]);
    assert!(matches!(
        w.events[0].payload,
        EventPayload::UserMessage { .. }
    ));
    // Events after `after_seq = 0` were skipped: a client drops whatever it cached.
    assert_eq!((w.start_seq, w.has_older, w.reset), (47, true, true));
    // The model is known without loading the history before the window.
    assert_eq!(w.context.len(), 1);
    assert!(
        matches!(&w.context[0].payload, EventPayload::SessionInit { model, .. } if model == "model-a")
    );

    // A turn longer than twice the tail is cut instead of loaded completely.
    let (_tmp, store, bot, sid) = store_with_session();
    append_turns(&store, bot, sid, 1, 30); // seqs 1..=31
    let w = store.tail_events(sid, 0, 5).unwrap();
    assert_eq!(seqs(&w.events), vec![27, 28, 29, 30, 31]);
    assert!(w.has_older);
    assert!(w.context.is_empty(), "no session_init recorded");
}

#[test]
fn older_pages_walk_back_to_the_first_event() {
    let (_tmp, store, bot, sid) = store_with_session();
    append_turns(&store, bot, sid, 5, 4); // seqs 1..=25
    let w = store.tail_events(sid, 0, 5).unwrap();
    assert_eq!(w.start_seq, 21);

    let (page, has_older) = store.events_before(sid, w.start_seq, 8, None).unwrap();
    assert_eq!(seqs(&page), (13..=20).collect::<Vec<_>>());
    assert!(has_older);
    let (page, has_older) = store.events_before(sid, 13, 8, None).unwrap();
    assert_eq!(seqs(&page), (5..=12).collect::<Vec<_>>());
    assert!(has_older);
    // The last page is short and reports the start of the history.
    let (page, has_older) = store.events_before(sid, 5, 8, None).unwrap();
    assert_eq!(seqs(&page), vec![1, 2, 3, 4]);
    assert!(!has_older);
    let (page, has_older) = store.events_before(sid, 1, 8, None).unwrap();
    assert!(page.is_empty() && !has_older);
}

#[test]
fn down_to_seq_extends_a_page_to_reach_a_search_hit() {
    let (_tmp, store, bot, sid) = store_with_session();
    append_turns(&store, bot, sid, 10, 9); // seqs 1..=100
    let (page, has_older) = store.events_before(sid, 90, 5, Some(30)).unwrap();
    assert_eq!(seqs(&page), (30..90).collect::<Vec<_>>());
    assert!(has_older);
    // A floor above the page size changes nothing.
    let (page, _) = store.events_before(sid, 90, 5, Some(88)).unwrap();
    assert_eq!(seqs(&page), (85..90).collect::<Vec<_>>());
    let (page, has_older) = store.events_before(sid, 90, 5, Some(0)).unwrap();
    assert_eq!(page.len(), 89);
    assert!(!has_older);
}

#[test]
fn incremental_subscribe_continues_or_resets_the_cached_history() {
    let (_tmp, store, bot, sid) = store_with_session();
    append_turns(&store, bot, sid, 4, 4); // seqs 1..=20
    // Few new events since the client's last seq: contiguous, nothing reset.
    let w = store.tail_events(sid, 17, 10).unwrap();
    assert_eq!(seqs(&w.events), vec![18, 19, 20]);
    assert_eq!((w.start_seq, w.has_older, w.reset), (18, true, false));
    // Nothing new: an empty window right after the cached events.
    let w = store.tail_events(sid, 20, 10).unwrap();
    assert!(w.events.is_empty());
    assert_eq!((w.start_seq, w.has_older, w.reset), (21, true, false));
    // Too many new events: the window skips some, the client must drop its cache.
    let w = store.tail_events(sid, 2, 3).unwrap();
    assert_eq!(seqs(&w.events), vec![16, 17, 18, 19, 20]);
    assert!(w.reset && w.has_older);
    // Never widened back over the client's cached events (the turn started at 16).
    let w = store.tail_events(sid, 16, 3).unwrap();
    assert_eq!(seqs(&w.events), vec![18, 19, 20]);
    assert!(w.reset);
    // `tail = 0` only reports the window position.
    let w = store.tail_events(sid, 0, 0).unwrap();
    assert!(w.events.is_empty());
    assert_eq!((w.start_seq, w.has_older, w.reset), (21, true, true));
}

#[test]
fn pages_stay_consistent_while_events_are_appended_concurrently() {
    let (_tmp, store, bot, sid) = store_with_session();
    append_turns(&store, bot, sid, 20, 4); // seqs 1..=100
    let store = Arc::new(store);
    let w = store.tail_events(sid, 0, 10).unwrap();
    let start = w.start_seq;

    let writer = {
        let store = Arc::clone(&store);
        std::thread::spawn(move || append_turns(&store, bot, sid, 50, 4))
    };
    // Walk back while the writer appends 250 more events at the newest end.
    let mut loaded = seqs(&w.events);
    let mut before = start;
    loop {
        let (page, has_older) = store.events_before(sid, before, 7, None).unwrap();
        let mut page_seqs = seqs(&page);
        assert!(page_seqs.iter().all(|s| *s < before), "pages never overlap");
        page_seqs.extend(loaded);
        loaded = page_seqs;
        match page.first() {
            Some(first) if has_older => before = first.seq,
            _ => break,
        }
    }
    writer.join().unwrap();
    let window_end = w.events.last().unwrap().seq;
    assert_eq!(
        loaded,
        (1..=window_end).collect::<Vec<_>>(),
        "no gaps, no duplicates"
    );
    // The newest events appended meanwhile follow the window seamlessly.
    let next = store.tail_events(sid, window_end, 1_000).unwrap();
    assert_eq!(next.events.first().map(|e| e.seq), Some(window_end + 1));
    assert_eq!(next.events.last().map(|e| e.seq), Some(350));
    assert!(!next.reset);
}

#[test]
fn newer_pages_walk_forward_to_the_newest_event() {
    let (_tmp, store, bot, sid) = store_with_session();
    append_turns(&store, bot, sid, 5, 4); // seqs 1..=25
    let (events, has_newer) = store.events_after(sid, 10, 10).unwrap();
    assert_eq!(seqs(&events), (11..=20).collect::<Vec<_>>());
    assert!(has_newer);
    // Exactly the rest: nothing newer.
    let (events, has_newer) = store.events_after(sid, 20, 5).unwrap();
    assert_eq!(seqs(&events), vec![21, 22, 23, 24, 25]);
    assert!(!has_newer);
    let (events, has_newer) = store.events_after(sid, 25, 5).unwrap();
    assert!(events.is_empty() && !has_newer);
    // A zero limit only answers whether newer events exist.
    assert_eq!(store.events_after(sid, 24, 0).unwrap(), (Vec::new(), true));
    assert_eq!(store.events_after(sid, 25, 0).unwrap(), (Vec::new(), false));
}

#[test]
fn window_around_a_seq_covers_both_sides_and_reports_the_rest() {
    let (_tmp, store, bot, sid) = store_with_session();
    store.append_event(sid, bot, init("model-b")).unwrap(); // seq 1
    append_turns(&store, bot, sid, 20, 4); // seqs 2..=101
    let w = store.events_around(sid, 50, 5).unwrap();
    assert_eq!(seqs(&w.events), (45..=54).collect::<Vec<_>>());
    assert_eq!((w.start_seq, w.has_older, w.has_newer), (45, true, true));
    assert!(
        matches!(&w.context[..], [e] if matches!(&e.payload, EventPayload::SessionInit { model, .. } if model == "model-b"))
    );
    // Near the start: fewer events before, no older ones.
    let w = store.events_around(sid, 3, 5).unwrap();
    assert_eq!(seqs(&w.events), (1..=7).collect::<Vec<_>>());
    assert_eq!((w.start_seq, w.has_older, w.has_newer), (1, false, true));
    assert!(w.context.is_empty());
    // Near the end: the window reaches the newest event.
    let w = store.events_around(sid, 99, 5).unwrap();
    assert_eq!(seqs(&w.events), (94..=101).collect::<Vec<_>>());
    assert!(w.has_older && !w.has_newer);
    // Past the end: only older events, the window starts where they do.
    let w = store.events_around(sid, 500, 3).unwrap();
    assert_eq!(seqs(&w.events), vec![99, 100, 101]);
    assert!(w.has_older && !w.has_newer);
    // An empty session.
    let (_tmp, store, _bot, sid) = store_with_session();
    let w = store.events_around(sid, 7, 3).unwrap();
    assert!(w.events.is_empty());
    assert_eq!((w.start_seq, w.has_older, w.has_newer), (7, false, false));
}
