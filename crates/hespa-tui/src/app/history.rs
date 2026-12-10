//! Paged session history: the TUI subscribes with a tail window
//! ([`hespa_proto::DEFAULT_HISTORY_TAIL`] events) and loads older pages when the chat is
//! scrolled to the top (wheel, ↑, PageUp) or a search jump targets an older message.
//!
//! Input handlers only record a [`HistoryRequest`]; the main loop turns it into a
//! `load_older_events` frame with [`AppState::take_history_request`]. The chat scroll
//! offset counts rows from the bottom, so prepending older events keeps the view in place.

use hespa_proto::{
    ClientFrame, DEFAULT_HISTORY_PAGE, DEFAULT_HISTORY_TAIL, EventPayload, PendingPermission,
    ReplayWindow, SessionEvent,
};
use uuid::Uuid;

use super::AppState;

/// Events loaded before a search-jump target, so it does not sit at the very top.
const JUMP_CONTEXT_EVENTS: i64 = 20;

/// What is loaded of a session's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryWindow {
    /// Lowest loaded seq; older pages load before it.
    pub start_seq: i64,
    /// Older events exist on the daemon.
    pub has_older: bool,
    /// A `load_older_events` request is in flight.
    pub loading: bool,
}

/// A page of older history to request for `session_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryRequest {
    pub session_id: Uuid,
    /// Load at least down to this seq (search jumps).
    pub down_to_seq: Option<i64>,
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

    /// The history window of the chat on screen, if its history is paged.
    pub fn active_history_window(&self) -> Option<HistoryWindow> {
        if self.active_remote.is_some() {
            return None;
        }
        self.history_windows
            .get(&self.selected_session_id?)
            .copied()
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
        let context = window.as_ref().map_or(&[][..], |w| w.context.as_slice());
        for ev in context.iter().chain(&events) {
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
        let entry = self.events_by_session.entry(session_id).or_default();
        let had_events = !entry.is_empty();
        match &window {
            Some(w) => {
                if w.reset {
                    entry.clear();
                }
                if w.reset || !had_events {
                    self.history_windows.insert(
                        session_id,
                        HistoryWindow {
                            start_seq: w.start_seq,
                            has_older: w.has_older,
                            loading: false,
                        },
                    );
                }
            }
            // A full replay (older daemon): everything is loaded.
            None if !had_events => {
                self.history_windows.remove(&session_id);
            }
            None => {}
        }
        merge_events(entry, events);
        self.pending_permissions
            .insert(session_id, pending_permissions);
        self.reconcile_prompt_ui(None);
        self.queue_jump_history();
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

    /// Asks for the next older page of the chat on screen (scrolled to the top).
    pub fn want_older_history(&mut self) {
        let Some(sid) = self.selected_session_id else {
            return;
        };
        if self
            .active_history_window()
            .is_some_and(|w| w.has_older && !w.loading)
        {
            self.history_request = Some(HistoryRequest {
                session_id: sid,
                down_to_seq: None,
            });
        }
    }

    /// Requests the history a pending search jump needs when it targets an event older
    /// than the loaded window.
    pub(super) fn queue_jump_history(&mut self) {
        let Some(jump) = self.pending_chat_jump.get() else {
            return;
        };
        let Some(w) = self.history_windows.get(&jump.session_id) else {
            return;
        };
        if w.has_older && jump.seq < w.start_seq {
            self.history_request = Some(HistoryRequest {
                session_id: jump.session_id,
                down_to_seq: Some(jump.seq.saturating_sub(JUMP_CONTEXT_EVENTS).max(0)),
            });
        }
    }

    /// Whether a search jump to `seq` in `session_id` still waits for older history.
    pub fn jump_waits_for_history(&self, session_id: Uuid, seq: i64) -> bool {
        self.history_windows
            .get(&session_id)
            .is_some_and(|w| w.has_older && seq < w.start_seq)
    }

    /// The pending older-history request as a `load_older_events` frame (marks it loading).
    pub fn take_history_request(&mut self) -> Option<ClientFrame> {
        let req = self.history_request.take()?;
        let w = self.history_windows.get_mut(&req.session_id)?;
        if !w.has_older || (w.loading && req.down_to_seq.is_none()) {
            return None;
        }
        w.loading = true;
        Some(ClientFrame::LoadOlderEvents {
            session_id: req.session_id,
            before_seq: w.start_seq,
            limit: DEFAULT_HISTORY_PAGE,
            down_to_seq: req.down_to_seq,
        })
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
                loading: false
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
    fn search_jump_to_an_older_message_loads_down_to_it() {
        let (mut state, sid) = connected_state();
        state.request_chat_jump(sid, 100);
        state.apply_replay(
            sid,
            vec![ev(500, sid, "x")],
            Vec::new(),
            window(500, true, false),
        );
        assert!(state.jump_waits_for_history(sid, 100));
        assert_eq!(
            state.take_history_request(),
            Some(ClientFrame::LoadOlderEvents {
                session_id: sid,
                before_seq: 500,
                limit: DEFAULT_HISTORY_PAGE,
                down_to_seq: Some(80),
            })
        );
        state.apply_older_events(sid, 500, vec![ev(80, sid, "p"), ev(100, sid, "q")], true);
        assert!(!state.jump_waits_for_history(sid, 100));
        assert_eq!(state.take_history_request(), None);
        assert_eq!(
            state.pending_chat_jump.get().map(|j: ChatJump| j.seq),
            Some(100)
        );
    }
}
