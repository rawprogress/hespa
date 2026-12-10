//! Paged session history: the TUI subscribes with a tail window
//! ([`hespa_proto::DEFAULT_HISTORY_TAIL`] events) and loads older pages when the chat is
//! scrolled to the top (wheel, ↑, PageUp).
//!
//! A search jump to a message close before the window loads down to it; one further back
//! replaces the loaded events with a window around it (`load_events_around`). Until newer
//! pages (scrolling down at the bottom, PageDown) reach the live tail again, live events
//! are held back so the transcript stays contiguous; End jumps straight to the tail.
//!
//! Remote sessions page through the mesh stream when the peer answers with a window.
//!
//! Input handlers only record a [`HistoryRequest`]; the main loop turns it into a frame
//! with [`AppState::take_history_request`]. The chat scroll offset counts rows from the
//! bottom, so prepending older events keeps the view in place; appended newer pages are
//! compensated by the renderer ([`AppState::newer_page_anchor`]).

use hespa_proto::{
    ClientFrame, DEFAULT_HISTORY_AROUND, DEFAULT_HISTORY_PAGE, DEFAULT_HISTORY_TAIL, EventPayload,
    PendingPermission, ReplayWindow, SessionEvent,
};
use uuid::Uuid;

use super::AppState;

/// Events loaded before a search-jump target, so it does not sit at the very top.
const JUMP_CONTEXT_EVENTS: i64 = 20;

/// Live events held back per session while a window around an older message is shown.
const MAX_HELD_LIVE_EVENTS: usize = 5_000;

/// What is loaded of a session's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryWindow {
    /// Lowest loaded seq; older pages load before it.
    pub start_seq: i64,
    /// Older events exist on the daemon.
    pub has_older: bool,
    /// A `load_older_events` request is in flight.
    pub loading: bool,
    /// Events newer than the loaded ones exist: the window was loaded around a jump
    /// target and does not reach the live tail yet.
    pub has_newer: bool,
    /// A `load_newer_events` / `load_events_around` request is in flight.
    pub loading_newer: bool,
}

impl HistoryWindow {
    fn tail(start_seq: i64, has_older: bool) -> Self {
        Self {
            start_seq,
            has_older,
            loading: false,
            has_newer: false,
            loading_newer: false,
        }
    }
}

/// What to load of a session's history next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryLoad {
    /// The page before the window, at least down to `down_to_seq` (search jumps).
    Older { down_to_seq: Option<i64> },
    /// The page after the loaded events (toward the live tail).
    Newer,
    /// A window around `seq`, replacing the loaded events.
    Around { seq: i64 },
    /// The newest events, replacing the loaded ones (back to the live tail).
    Latest,
}

/// A history request for `session_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryRequest {
    pub session_id: Uuid,
    pub load: HistoryLoad,
}

/// Merges `incoming` into the seq-sorted `entry`, keeping the cached copy of a seq.
fn merge_events(entry: &mut Vec<SessionEvent>, incoming: Vec<SessionEvent>) {
    if incoming.is_empty() {
        return;
    }
    entry.extend(incoming);
    // Stable: the cached event stays in front of a re-delivered copy of the same seq.
    entry.sort_by_key(|e| e.seq);
    // Ephemeral events (seq 0) are never deduplicated.
    entry.dedup_by(|later, earlier| later.seq != 0 && later.seq == earlier.seq);
}

impl AppState {
    /// `subscribe` for `session_id`: continues after the cached events, newest
    /// [`DEFAULT_HISTORY_TAIL`] at most.
    pub fn subscribe_frame(&self, session_id: Uuid) -> ClientFrame {
        ClientFrame::Subscribe {
            session_id,
            after_seq: self.last_seq_for_session(session_id),
            tail: Some(DEFAULT_HISTORY_TAIL),
        }
    }

    /// `remote_subscribe` for a session on `host_name`, paged like [`Self::subscribe_frame`].
    pub fn remote_subscribe_frame(&self, host_name: String, session_id: Uuid) -> ClientFrame {
        ClientFrame::RemoteSubscribe {
            host_name,
            session_id,
            after_seq: self.last_seq_for_session(session_id),
            tail: Some(DEFAULT_HISTORY_TAIL),
        }
    }

    /// The history window of the chat on screen, if its history is paged.
    pub fn active_history_window(&self) -> Option<HistoryWindow> {
        self.active_history().map(|(_, w)| w)
    }

    /// Whether live events of `session_id` are held back (a window around an older
    /// message is loaded and newer pages have not reached the tail yet).
    pub fn holds_live_events(&self, session_id: Uuid) -> bool {
        self.history_windows
            .get(&session_id)
            .is_some_and(|w| w.has_newer)
    }

    /// Holds a live event back while the loaded window does not reach the tail. Returns
    /// `false` when the event should be applied as usual.
    pub(super) fn hold_live_event(&mut self, event: &SessionEvent) -> bool {
        if event.seq == 0 || !self.holds_live_events(event.session_id) {
            return false;
        }
        let held = self.held_live_events.entry(event.session_id).or_default();
        if held.len() < MAX_HELD_LIVE_EVENTS {
            held.push(event.clone());
        }
        true
    }

    /// The window reached the live tail: applies the live events held back meanwhile.
    fn release_held_events(&mut self, session_id: Uuid) {
        if let Some(held) = self.held_live_events.remove(&session_id) {
            merge_events(self.events_by_session.entry(session_id).or_default(), held);
        }
    }

    /// Applies a `replay`: merges the events, adopts the window of a fresh or reset
    /// subscription and picks up the model from the window's context.
    pub(super) fn apply_replay(
        &mut self,
        session_id: Uuid,
        events: Vec<SessionEvent>,
        pending_permissions: Vec<PendingPermission>,
        window: Option<ReplayWindow>,
    ) {
        self.apply_context(window.as_ref().map_or(&[][..], |w| w.context.as_slice()));
        self.apply_context(&events);
        let entry = self.events_by_session.entry(session_id).or_default();
        let had_events = !entry.is_empty();
        match &window {
            Some(w) => {
                if w.reset {
                    entry.clear();
                }
                if w.reset || !had_events {
                    self.history_windows
                        .insert(session_id, HistoryWindow::tail(w.start_seq, w.has_older));
                } else if let Some(cur) = self.history_windows.get_mut(&session_id) {
                    // An incremental replay continues right after the cached events.
                    cur.has_newer = false;
                    cur.loading_newer = false;
                }
                if w.reset {
                    self.held_live_events.remove(&session_id);
                }
            }
            // A full replay (older daemon or peer): everything is loaded.
            None if !had_events => {
                self.history_windows.remove(&session_id);
            }
            None => {}
        }
        merge_events(
            self.events_by_session.entry(session_id).or_default(),
            events,
        );
        self.release_held_events(session_id);
        self.pending_permissions
            .insert(session_id, pending_permissions);
        self.reconcile_prompt_ui(None);
        self.queue_jump_history();
    }

    /// Picks up the model and slash commands from `session_init` events.
    fn apply_context(&mut self, events: &[SessionEvent]) {
        for ev in events {
            if let EventPayload::SessionInit {
                model,
                slash_commands,
                ..
            } = &ev.payload
            {
                self.active_model = Some(model.clone());
                if !slash_commands.is_empty() {
                    self.engine_slash_commands = slash_commands.clone();
                }
            }
        }
    }

    /// Applies an `older_events` page.
    pub(super) fn apply_older_events(
        &mut self,
        session_id: Uuid,
        before_seq: i64,
        events: Vec<SessionEvent>,
        has_older: bool,
    ) {
        let first = events.first().map(|e| e.seq);
        if let Some(w) = self.history_windows.get_mut(&session_id) {
            w.loading = false;
            match first {
                Some(first) if first <= w.start_seq => {
                    w.start_seq = first;
                    w.has_older = has_older;
                }
                None if before_seq == w.start_seq => w.has_older = has_older,
                _ => {}
            }
        }
        merge_events(
            self.events_by_session.entry(session_id).or_default(),
            events,
        );
        self.queue_jump_history();
    }

    /// Applies a `newer_events` page; without more newer events the window reached the
    /// live tail and the held-back live events follow.
    pub(super) fn apply_newer_events(
        &mut self,
        session_id: Uuid,
        after_seq: i64,
        events: Vec<SessionEvent>,
        has_newer: bool,
    ) {
        let last_seq = self.last_seq_for_session(session_id);
        let Some(w) = self.history_windows.get_mut(&session_id) else {
            return;
        };
        w.loading_newer = false;
        // A page for an older request (the window moved meanwhile) is dropped.
        if !w.has_newer || after_seq != last_seq {
            return;
        }
        w.has_newer = has_newer;
        if !events.is_empty() && Some(session_id) == self.active_session_id() {
            self.newer_page_anchor.set(Some(self.last_max_scroll.get()));
        }
        merge_events(
            self.events_by_session.entry(session_id).or_default(),
            events,
        );
        if !has_newer {
            self.release_held_events(session_id);
        }
        self.queue_jump_history();
    }

    /// Applies an `events_around` window: it replaces the loaded events.
    pub(super) fn apply_events_around(
        &mut self,
        session_id: Uuid,
        events: Vec<SessionEvent>,
        start_seq: i64,
        has_older: bool,
        has_newer: bool,
        context: &[SessionEvent],
    ) {
        self.apply_context(context);
        self.apply_context(&events);
        let held = if has_newer {
            None
        } else {
            self.held_live_events.remove(&session_id)
        };
        let entry = self.events_by_session.entry(session_id).or_default();
        entry.clear();
        merge_events(entry, events);
        if let Some(held) = held {
            merge_events(entry, held);
        }
        self.history_windows.insert(
            session_id,
            HistoryWindow {
                has_newer,
                ..HistoryWindow::tail(start_seq, has_older)
            },
        );
        if !has_newer && Some(session_id) == self.active_session_id() {
            self.scroll_offset = 0;
        }
        self.queue_jump_history();
    }

    /// Asks for the next older page of the chat on screen (scrolled to the top).
    pub fn want_older_history(&mut self) {
        if let Some((sid, w)) = self.active_history()
            && w.has_older
            && !w.loading
        {
            self.history_request = Some(HistoryRequest {
                session_id: sid,
                load: HistoryLoad::Older { down_to_seq: None },
            });
        }
    }

    /// Asks for the next newer page of the chat on screen (scrolled to the bottom of a
    /// window that does not reach the live tail).
    pub fn want_newer_history(&mut self) {
        if let Some((sid, w)) = self.active_history()
            && w.has_newer
            && !w.loading_newer
        {
            self.history_request = Some(HistoryRequest {
                session_id: sid,
                load: HistoryLoad::Newer,
            });
        }
    }

    /// Scrolls the chat to the bottom; a window that does not reach the live tail is
    /// replaced by the newest events.
    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
        if let Some((sid, w)) = self.active_history()
            && w.has_newer
        {
            self.history_request = Some(HistoryRequest {
                session_id: sid,
                load: HistoryLoad::Latest,
            });
        }
    }

    fn active_history(&self) -> Option<(Uuid, HistoryWindow)> {
        let sid = self.active_session_id()?;
        Some((sid, *self.history_windows.get(&sid)?))
    }

    /// Requests the history a pending search jump needs when it targets an event outside
    /// the loaded window: the page down to it when it is close, else a window around it.
    pub(super) fn queue_jump_history(&mut self) {
        let Some(jump) = self.pending_chat_jump.get() else {
            return;
        };
        let Some(w) = self.history_windows.get(&jump.session_id).copied() else {
            return;
        };
        if w.loading_newer {
            return;
        }
        let load = if w.has_older && jump.seq < w.start_seq {
            if w.start_seq - jump.seq <= i64::from(DEFAULT_HISTORY_PAGE) {
                HistoryLoad::Older {
                    down_to_seq: Some(jump.seq.saturating_sub(JUMP_CONTEXT_EVENTS).max(0)),
                }
            } else {
                HistoryLoad::Around { seq: jump.seq }
            }
        } else if w.has_newer && jump.seq > self.last_seq_for_session(jump.session_id) {
            HistoryLoad::Around { seq: jump.seq }
        } else {
            return;
        };
        self.history_request = Some(HistoryRequest {
            session_id: jump.session_id,
            load,
        });
    }

    /// Whether a search jump to `seq` in `session_id` still waits for history outside the
    /// loaded window.
    pub fn jump_waits_for_history(&self, session_id: Uuid, seq: i64) -> bool {
        self.history_windows.get(&session_id).is_some_and(|w| {
            (w.has_older && seq < w.start_seq)
                || (w.has_newer && seq > self.last_seq_for_session(session_id))
        })
    }

    /// The pending history request as a frame (marks it in flight).
    pub fn take_history_request(&mut self) -> Option<ClientFrame> {
        let req = self.history_request.take()?;
        let session_id = req.session_id;
        let last_seq = self.last_seq_for_session(session_id);
        let remote_host = self
            .active_remote
            .as_ref()
            .filter(|(_, _, sid)| *sid == session_id)
            .map(|(host, _, _)| host.clone());
        let w = self.history_windows.get_mut(&session_id)?;
        match req.load {
            HistoryLoad::Older { down_to_seq } => {
                if !w.has_older || (w.loading && down_to_seq.is_none()) {
                    return None;
                }
                w.loading = true;
                Some(match remote_host {
                    Some(host_name) => ClientFrame::RemoteLoadOlderEvents {
                        host_name,
                        session_id,
                        before_seq: w.start_seq,
                        limit: DEFAULT_HISTORY_PAGE,
                        down_to_seq,
                    },
                    None => ClientFrame::LoadOlderEvents {
                        session_id,
                        before_seq: w.start_seq,
                        limit: DEFAULT_HISTORY_PAGE,
                        down_to_seq,
                    },
                })
            }
            // Remote sessions only page backwards (jumps target local sessions).
            _ if remote_host.is_some() => None,
            HistoryLoad::Newer => {
                if !w.has_newer || w.loading_newer {
                    return None;
                }
                w.loading_newer = true;
                Some(ClientFrame::LoadNewerEvents {
                    session_id,
                    after_seq: last_seq,
                    limit: DEFAULT_HISTORY_PAGE,
                })
            }
            HistoryLoad::Around { seq } => {
                w.loading_newer = true;
                Some(ClientFrame::LoadEventsAround {
                    session_id,
                    seq,
                    radius: DEFAULT_HISTORY_AROUND,
                })
            }
            HistoryLoad::Latest => {
                w.loading_newer = true;
                // A window "around" the end is the newest events.
                Some(ClientFrame::LoadEventsAround {
                    session_id,
                    seq: i64::MAX,
                    radius: DEFAULT_HISTORY_TAIL,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::chat_jump::ChatJump;
    use crate::theme::Theme;
    use chrono::Utc;
    use std::path::PathBuf;

    fn ev(seq: i64, sid: Uuid, text: &str) -> SessionEvent {
        SessionEvent {
            seq,
            session_id: sid,
            ts: Utc::now(),
            payload: EventPayload::AssistantText {
                text: text.to_owned(),
                thinking_duration_ms: None,
            },
        }
    }

    fn connected_state() -> (AppState, Uuid) {
        let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
        let sid = Uuid::new_v4();
        state.selected_session_id = Some(sid);
        (state, sid)
    }

    fn window(start_seq: i64, has_older: bool, reset: bool) -> Option<ReplayWindow> {
        Some(ReplayWindow {
            start_seq,
            has_older,
            reset,
            context: Vec::new(),
        })
    }

    fn seqs(state: &AppState, sid: Uuid) -> Vec<i64> {
        state.events_by_session[&sid]
            .iter()
            .map(|e| e.seq)
            .collect()
    }

    #[test]
    fn tail_window_then_older_pages_until_the_start() {
        let (mut state, sid) = connected_state();
        assert_eq!(
            state.subscribe_frame(sid),
            ClientFrame::Subscribe {
                session_id: sid,
                after_seq: 0,
                tail: Some(DEFAULT_HISTORY_TAIL),
            }
        );
        state.apply_replay(
            sid,
            vec![ev(9, sid, "i"), ev(10, sid, "j")],
            Vec::new(),
            window(9, true, false),
        );
        // Not at the top yet: nothing requested.
        assert_eq!(state.take_history_request(), None);

        state.want_older_history();
        let frame = state.take_history_request();
        assert_eq!(
            frame,
            Some(ClientFrame::LoadOlderEvents {
                session_id: sid,
                before_seq: 9,
                limit: DEFAULT_HISTORY_PAGE,
                down_to_seq: None,
            })
        );
        // In flight: scrolling again does not send a duplicate request.
        state.want_older_history();
        assert_eq!(state.take_history_request(), None);

        state.apply_older_events(sid, 9, vec![ev(5, sid, "e"), ev(8, sid, "h")], true);
        assert_eq!(seqs(&state, sid), vec![5, 8, 9, 10]);
        assert_eq!(
            state.active_history_window(),
            Some(HistoryWindow {
                start_seq: 5,
                has_older: true,
                loading: false,
                has_newer: false,
                loading_newer: false,
            })
        );
        state.want_older_history();
        assert!(matches!(
            state.take_history_request(),
            Some(ClientFrame::LoadOlderEvents { before_seq: 5, .. })
        ));
        state.apply_older_events(sid, 5, vec![ev(1, sid, "a")], false);
        assert_eq!(seqs(&state, sid), vec![1, 5, 8, 9, 10]);
        state.want_older_history();
        assert_eq!(state.take_history_request(), None, "history fully loaded");
    }

    #[test]
    fn reconnect_keeps_the_window_and_a_reset_replaces_the_cache() {
        let (mut state, sid) = connected_state();
        state.apply_replay(
            sid,
            vec![ev(9, sid, "i")],
            Vec::new(),
            window(9, true, false),
        );
        // Incremental resubscribe (after_seq = 9): the cached window stays.
        assert!(matches!(
            state.subscribe_frame(sid),
            ClientFrame::Subscribe { after_seq: 9, .. }
        ));
        state.apply_replay(
            sid,
            vec![ev(10, sid, "j")],
            Vec::new(),
            window(10, true, false),
        );
        assert_eq!(seqs(&state, sid), vec![9, 10]);
        assert_eq!(state.active_history_window().map(|w| w.start_seq), Some(9));
        // Too much happened while away: the daemon resets the window.
        state.apply_replay(
            sid,
            vec![ev(900, sid, "z")],
            Vec::new(),
            window(900, true, true),
        );
        assert_eq!(seqs(&state, sid), vec![900]);
        assert_eq!(
            state.active_history_window().map(|w| w.start_seq),
            Some(900)
        );
    }

    #[test]
    fn full_replay_from_an_older_daemon_disables_paging() {
        let (mut state, sid) = connected_state();
        state.apply_replay(
            sid,
            vec![ev(1, sid, "a"), ev(1, sid, "a")],
            Vec::new(),
            None,
        );
        assert_eq!(seqs(&state, sid), vec![1]);
        assert_eq!(state.active_history_window(), None);
        state.want_older_history();
        assert_eq!(state.take_history_request(), None);
    }

    #[test]
    fn search_jump_close_before_the_window_loads_down_to_it() {
        let (mut state, sid) = connected_state();
        state.request_chat_jump(sid, 300);
        state.apply_replay(
            sid,
            vec![ev(500, sid, "x")],
            Vec::new(),
            window(500, true, false),
        );
        assert!(state.jump_waits_for_history(sid, 300));
        assert_eq!(
            state.take_history_request(),
            Some(ClientFrame::LoadOlderEvents {
                session_id: sid,
                before_seq: 500,
                limit: DEFAULT_HISTORY_PAGE,
                down_to_seq: Some(280),
            })
        );
        state.apply_older_events(sid, 500, vec![ev(280, sid, "p"), ev(300, sid, "q")], true);
        assert!(!state.jump_waits_for_history(sid, 300));
        assert_eq!(state.take_history_request(), None);
        assert_eq!(
            state.pending_chat_jump.get().map(|j: ChatJump| j.seq),
            Some(300)
        );
    }

    fn live(state: &mut AppState, seq: i64, sid: Uuid) {
        state.apply_server_frame(hespa_proto::ServerFrame::Event {
            event: ev(seq, sid, "live"),
        });
    }

    #[test]
    fn search_jump_far_back_loads_a_window_around_it_then_newer_pages_reach_the_tail() {
        let (mut state, sid) = connected_state();
        state.apply_replay(
            sid,
            vec![ev(5000, sid, "tail")],
            Vec::new(),
            window(5000, true, false),
        );
        state.request_chat_jump(sid, 100);
        assert_eq!(
            state.take_history_request(),
            Some(ClientFrame::LoadEventsAround {
                session_id: sid,
                seq: 100,
                radius: DEFAULT_HISTORY_AROUND,
            })
        );
        assert!(state.jump_waits_for_history(sid, 100));
        state.apply_events_around(
            sid,
            vec![ev(99, sid, "a"), ev(100, sid, "b"), ev(101, sid, "c")],
            99,
            true,
            true,
            &[],
        );
        // The window replaced the tail; the jump can land.
        assert_eq!(seqs(&state, sid), vec![99, 100, 101]);
        assert!(!state.jump_waits_for_history(sid, 100));
        let w = state.active_history_window().unwrap();
        assert!(w.has_older && w.has_newer && !w.loading_newer);

        // Live events wait until the window reaches the tail.
        live(&mut state, 5001, sid);
        assert_eq!(seqs(&state, sid), vec![99, 100, 101]);
        assert!(state.holds_live_events(sid));

        // Scrolling down at the bottom loads the next newer page.
        state.scroll_down(3);
        assert_eq!(
            state.take_history_request(),
            Some(ClientFrame::LoadNewerEvents {
                session_id: sid,
                after_seq: 101,
                limit: DEFAULT_HISTORY_PAGE,
            })
        );
        state.scroll_down(3);
        assert_eq!(state.take_history_request(), None, "a page is in flight");
        state.apply_newer_events(sid, 101, vec![ev(102, sid, "d")], true);
        assert_eq!(seqs(&state, sid), vec![99, 100, 101, 102]);
        // A stale page (the window moved meanwhile) is dropped.
        state.apply_newer_events(sid, 50, vec![ev(51, sid, "x")], false);
        assert!(state.holds_live_events(sid));

        state.want_newer_history();
        assert!(matches!(
            state.take_history_request(),
            Some(ClientFrame::LoadNewerEvents { after_seq: 102, .. })
        ));
        state.apply_newer_events(
            sid,
            102,
            vec![ev(4999, sid, "e"), ev(5000, sid, "f")],
            false,
        );
        // At the tail: the held live event follows and new ones apply directly.
        assert_eq!(seqs(&state, sid), vec![99, 100, 101, 102, 4999, 5000, 5001]);
        assert!(!state.holds_live_events(sid));
        live(&mut state, 5002, sid);
        assert_eq!(seqs(&state, sid).last(), Some(&5002));
        state.want_newer_history();
        assert_eq!(state.take_history_request(), None);
    }

    #[test]
    fn end_replaces_a_window_around_an_older_message_with_the_latest_events() {
        let (mut state, sid) = connected_state();
        state.apply_replay(
            sid,
            vec![ev(900, sid, "t")],
            Vec::new(),
            window(900, true, false),
        );
        state.apply_events_around(sid, vec![ev(10, sid, "a")], 10, true, true, &[]);
        state.scroll_offset = 7;
        live(&mut state, 901, sid);
        state.scroll_to_bottom();
        assert_eq!(
            state.take_history_request(),
            Some(ClientFrame::LoadEventsAround {
                session_id: sid,
                seq: i64::MAX,
                radius: DEFAULT_HISTORY_TAIL,
            })
        );
        state.apply_events_around(
            sid,
            vec![ev(899, sid, "y"), ev(900, sid, "z")],
            899,
            true,
            false,
            &[],
        );
        assert_eq!(seqs(&state, sid), vec![899, 900, 901]);
        assert_eq!(state.scroll_offset, 0);
        assert!(!state.holds_live_events(sid));
        // Already at the tail: End only scrolls.
        state.scroll_to_bottom();
        assert_eq!(state.take_history_request(), None);
    }

    #[test]
    fn remote_sessions_page_older_history_through_the_stream() {
        let (mut state, sid) = connected_state();
        state.active_remote = Some(("box".to_owned(), "coder".to_owned(), sid));
        assert_eq!(
            state.remote_subscribe_frame("box".to_owned(), sid),
            ClientFrame::RemoteSubscribe {
                host_name: "box".to_owned(),
                session_id: sid,
                after_seq: 0,
                tail: Some(DEFAULT_HISTORY_TAIL),
            }
        );
        state.apply_server_frame(hespa_proto::ServerFrame::RemoteReplay {
            host_name: "box".to_owned(),
            session_id: sid,
            events: vec![ev(40, sid, "t")],
            pending_permissions: Vec::new(),
            window: window(40, true, true),
        });
        state.want_older_history();
        assert_eq!(
            state.take_history_request(),
            Some(ClientFrame::RemoteLoadOlderEvents {
                host_name: "box".to_owned(),
                session_id: sid,
                before_seq: 40,
                limit: DEFAULT_HISTORY_PAGE,
                down_to_seq: None,
            })
        );
        state.apply_server_frame(hespa_proto::ServerFrame::RemoteOlderEvents {
            host_name: "box".to_owned(),
            session_id: sid,
            before_seq: 40,
            events: vec![ev(1, sid, "a")],
            has_older: false,
        });
        assert_eq!(seqs(&state, sid), vec![1, 40]);
        assert!(!state.active_history_window().unwrap().has_older);
    }

    #[test]
    fn remote_peer_without_paging_replays_everything() {
        let (mut state, sid) = connected_state();
        state.active_remote = Some(("old".to_owned(), "coder".to_owned(), sid));
        state.apply_server_frame(hespa_proto::ServerFrame::RemoteReplay {
            host_name: "old".to_owned(),
            session_id: sid,
            events: vec![ev(1, sid, "a"), ev(2, sid, "b")],
            pending_permissions: Vec::new(),
            window: None,
        });
        assert_eq!(state.active_history_window(), None);
        state.want_older_history();
        assert_eq!(state.take_history_request(), None);
    }
}
