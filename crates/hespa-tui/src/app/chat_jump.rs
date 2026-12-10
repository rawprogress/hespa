//! Jump-to-message for search results: scrolls the chat to an event `seq` and
//! highlights it briefly.
//!
//! Opening a search hit stores a [`ChatJump`]. The chat renderer resolves it once the
//! session's events are loaded (the replay arrives asynchronously), requests the scroll
//! offset and starts a [`ChatHighlight`]; the main loop applies the request through
//! [`AppState::apply_chat_jump_results`].

use std::time::{Duration, Instant};

use uuid::Uuid;

use super::AppState;

/// How long a jumped-to message stays highlighted.
pub const CHAT_HIGHLIGHT: Duration = Duration::from_millis(2000);

/// How long a jump waits for the target session's events before giving up.
pub const CHAT_JUMP_WAIT: Duration = Duration::from_secs(8);

/// A requested jump to event `seq` in `session_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatJump {
    pub session_id: Uuid,
    pub seq: i64,
    pub requested_at: Instant,
}

/// A message highlighted after a jump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatHighlight {
    pub session_id: Uuid,
    pub seq: i64,
    pub since: Instant,
}

impl ChatHighlight {
    /// Whether the highlight is still visible at `now`.
    pub fn active_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) < CHAT_HIGHLIGHT
    }
}

/// Where a jump lands in the rendered transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JumpTarget {
    /// The target event is newer than the loaded events: wait for the replay.
    Wait,
    /// Scroll to wrapped row `row`, which renders event `seq` (`exact` = the requested one).
    Row { row: usize, seq: i64, exact: bool },
}

/// Resolves `target` against `seq_rows` (event seq → first wrapped row, ascending by seq).
///
/// An exact match wins; otherwise the nearest following loaded event is used (e.g. the
/// message was compacted away or older history is not loaded). A target newer than every
/// loaded event waits for the replay.
pub fn resolve_jump(seq_rows: &[(i64, usize)], target: i64) -> JumpTarget {
    match seq_rows.iter().find(|(seq, _)| *seq >= target) {
        Some(&(seq, row)) => JumpTarget::Row {
            row,
            seq,
            exact: seq == target,
        },
        None => JumpTarget::Wait,
    }
}

/// Wrapped rows `[start, end)` that render event `seq` (until the next event starts).
pub fn rows_for_seq(
    seq_rows: &[(i64, usize)],
    seq: i64,
    total_rows: usize,
) -> Option<(usize, usize)> {
    let idx = seq_rows.iter().position(|(s, _)| *s == seq)?;
    let start = seq_rows[idx].1;
    let end = seq_rows[idx + 1..]
        .iter()
        .map(|(_, row)| *row)
        .find(|row| *row > start)
        .unwrap_or(total_rows);
    Some((start, end.max(start + 1).min(total_rows.max(start + 1))))
}

/// Scroll offset (rows from the bottom) that puts `row` about a third down the viewport.
pub fn scroll_offset_for_row(row: usize, inner_height: usize, max_scroll: usize) -> usize {
    let top = row.saturating_sub(inner_height / 3).min(max_scroll);
    max_scroll - top
}

impl AppState {
    /// Requests a jump to event `seq` of `session_id` (applied by the chat renderer).
    pub fn request_chat_jump(&mut self, session_id: Uuid, seq: i64) {
        self.pending_chat_jump.set(Some(ChatJump {
            session_id,
            seq,
            requested_at: Instant::now(),
        }));
        self.chat_highlight.set(None);
        self.queue_jump_history();
    }

    /// Applies the scroll offset and notice the chat renderer resolved for a jump.
    pub fn apply_chat_jump_results(&mut self) {
        if let Some(offset) = self.chat_jump_scroll.take() {
            self.scroll_offset = offset;
        }
        if let Some(notice) = self.chat_jump_notice.borrow_mut().take() {
            self.status_banner = Some(notice);
        }
    }

    /// The highlight to paint for the active session, if still visible.
    pub fn active_chat_highlight(&self, now: Instant) -> Option<ChatHighlight> {
        let hl = self.chat_highlight.get()?;
        (Some(hl.session_id) == self.active_session_id() && hl.active_at(now)).then_some(hl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_seq_wins_then_next_loaded_then_wait() {
        let rows = [(3, 0), (5, 4), (9, 10)];
        assert_eq!(
            resolve_jump(&rows, 5),
            JumpTarget::Row {
                row: 4,
                seq: 5,
                exact: true
            }
        );
        assert_eq!(
            resolve_jump(&rows, 1),
            JumpTarget::Row {
                row: 0,
                seq: 3,
                exact: false
            }
        );
        assert_eq!(
            resolve_jump(&rows, 6),
            JumpTarget::Row {
                row: 10,
                seq: 9,
                exact: false
            }
        );
        assert_eq!(resolve_jump(&rows, 12), JumpTarget::Wait);
        assert_eq!(resolve_jump(&[], 1), JumpTarget::Wait);
    }

    #[test]
    fn highlight_rows_span_until_the_next_event() {
        let rows = [(3, 0), (4, 0), (5, 4), (9, 10)];
        assert_eq!(rows_for_seq(&rows, 5, 20), Some((4, 10)));
        assert_eq!(rows_for_seq(&rows, 3, 20), Some((0, 4)));
        assert_eq!(rows_for_seq(&rows, 9, 20), Some((10, 20)));
        assert_eq!(rows_for_seq(&rows, 7, 20), None);
    }

    #[test]
    fn scroll_offset_places_the_row_in_the_upper_third() {
        // 100 rows, 30 visible: max_scroll 70.
        assert_eq!(scroll_offset_for_row(40, 30, 70), 70 - 30);
        assert_eq!(scroll_offset_for_row(2, 30, 70), 70);
        assert_eq!(scroll_offset_for_row(99, 30, 70), 0);
    }
}
