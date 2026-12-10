//! In-app text selection in the chat transcript.
//!
//! Mouse capture stays on (wheel scrolling, clickable cards), so the terminal's own
//! drag-select does not reach the transcript. Press-drag selects instead: positions are
//! kept in transcript coordinates (wrapped row, display column), so the selection follows
//! scrolling, and the copied text drops gutters, rails, card markers and code-box borders
//! while keeping code text and indentation.

use std::time::{Duration, Instant};

use ratatui::style::Color;
use ratatui::text::Line;
use unicode_width::UnicodeWidthChar;
use uuid::Uuid;

use super::{AppState, ChatRenderCache, ChatRowTarget};
use crate::markdown::WrapMeta;

/// Two presses closer than this on the same cell count as a double (or triple) click.
pub const MULTI_CLICK: Duration = Duration::from_millis(450);
/// Minimum pause between two auto-scroll steps while dragging past the top/bottom edge.
const AUTOSCROLL_EVERY: Duration = Duration::from_millis(50);

/// A cell in the transcript: wrapped row index (from the top) and display column inside
/// the chat text column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChatPos {
    pub row: usize,
    pub col: usize,
}

/// Selection state of the chat transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSelection {
    /// Transcript the positions belong to; a different session, width or loaded window
    /// makes the selection stale (rows moved).
    pub session_id: Option<Uuid>,
    pub wrap_width: usize,
    pub window_start: Option<i64>,
    pub anchor: ChatPos,
    pub head: ChatPos,
    /// The mouse button is still down.
    pub dragging: bool,
    /// Something is selected (the pointer moved, or a word / line was picked).
    pub active: bool,
    /// Click action on the pressed row that runs on release when the pointer did not move
    /// (copying a whole code block).
    pub pending_click: Option<ChatRowTarget>,
    /// Last screen row of the pointer while dragging (drives auto-scroll past the edges).
    pub pointer_row: Option<u16>,
    pub last_autoscroll: Option<Instant>,
}

impl ChatSelection {
    /// Start and end (inclusive) in reading order.
    pub fn range(&self) -> (ChatPos, ChatPos) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

/// Last press in the chat, for double / triple click detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatClick {
    pub at: Instant,
    pub col: u16,
    pub row: u16,
    pub count: u8,
}

struct RowCell {
    ch: char,
    col: usize,
    width: usize,
    bg: Option<Color>,
}

fn row_cells(line: &Line<'_>) -> Vec<RowCell> {
    let mut cells = Vec::new();
    let mut col = 0usize;
    for span in &line.spans {
        let bg = span.style.bg.or(line.style.bg);
        for ch in span.content.chars() {
            let width = UnicodeWidthChar::width(ch).unwrap_or(0);
            cells.push(RowCell { ch, col, width, bg });
            col += width;
        }
    }
    cells
}

/// Glyphs that frame content (rails, card borders, chevrons, status markers, spinners)
/// and are dropped at the start of a row.
fn is_decoration(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{259F}' | '\u{2800}'..='\u{28FF}')
        || matches!(
            ch,
            '▶' | '▸' | '▾' | '▹' | '▿' | '●' | '○' | '◆' | '◇' | '✓' | '✕' | '⊘'
        )
}

/// What a row contributes to copied text.
enum RowKind {
    /// Pure frame (code-box top / bottom border): contributes nothing, not even a newline.
    Skip,
    /// Text starts at this display column; `code` rows keep their indentation.
    Text { start_col: usize, code: bool },
}

fn row_kind(cells: &[RowCell], meta: WrapMeta, code_bg: Color) -> RowKind {
    if meta.continuation {
        // The repeated rail / hanging indent of a wrapped line.
        return RowKind::Text {
            start_col: usize::from(meta.prefix_w),
            code: false,
        };
    }
    let Some(first) = cells.iter().position(|c| c.ch != ' ') else {
        return RowKind::Text {
            start_col: usize::MAX,
            code: false,
        };
    };
    let in_code_box = cells[first].bg == Some(code_bg);
    match cells[first].ch {
        '╭' | '╰' if in_code_box => return RowKind::Skip,
        '│' if in_code_box => {
            // `│ ` border of a code row: exactly one space after it, the rest is code.
            let skip = if cells.get(first + 1).is_some_and(|c| c.ch == ' ') {
                2
            } else {
                1
            };
            let start_col = cells.get(first + skip).map_or(usize::MAX, |c| c.col);
            return RowKind::Text {
                start_col,
                code: true,
            };
        }
        _ => {}
    }
    let mut idx = first;
    while idx < cells.len() && is_decoration(cells[idx].ch) {
        idx += 1;
        while idx < cells.len() && cells[idx].ch == ' ' {
            idx += 1;
        }
    }
    RowKind::Text {
        start_col: cells.get(idx).map_or(usize::MAX, |c| c.col),
        code: false,
    }
}

/// Text of `line` between display columns `from..=to`, without the row's frame.
/// `None` for rows that are pure frame.
fn row_slice(
    line: &Line<'_>,
    meta: WrapMeta,
    code_bg: Color,
    from: usize,
    to: usize,
) -> Option<(String, bool)> {
    let cells = row_cells(line);
    let RowKind::Text { start_col, code } = row_kind(&cells, meta, code_bg) else {
        return None;
    };
    let lo = from.max(start_col);
    let text: String = cells
        .iter()
        .filter(|c| c.col >= lo && c.col <= to)
        .map(|c| c.ch)
        .collect();
    Some((text.trim_end().to_owned(), code))
}

/// Display columns `[start, end)` of `line` to highlight for a selection covering
/// `from..=to` (frame and trailing padding stay unhighlighted).
pub fn row_highlight(
    line: &Line<'_>,
    meta: WrapMeta,
    code_bg: Color,
    from: usize,
    to: usize,
) -> Option<(usize, usize)> {
    let cells = row_cells(line);
    let RowKind::Text { start_col, .. } = row_kind(&cells, meta, code_bg) else {
        return None;
    };
    let text_end = cells
        .iter()
        .rev()
        .find(|c| !c.ch.is_whitespace())
        .map_or(0, |c| c.col + c.width.max(1));
    let start = from.max(start_col);
    let end = to.saturating_add(1).min(text_end);
    (start < end).then_some((start, end))
}

/// Plain text of the transcript between `start` and `end` (inclusive). `row` returns a
/// wrapped row and its wrap metadata. Wrapped lines are rejoined, frames dropped, runs of
/// blank prose rows collapsed to one, and code rows kept verbatim (minus box padding).
pub fn selection_text<'a>(
    row: impl Fn(usize) -> Option<(&'a Line<'static>, WrapMeta)>,
    start: ChatPos,
    end: ChatPos,
    code_bg: Color,
) -> String {
    let mut lines: Vec<(String, bool)> = Vec::new();
    let mut prev_emitted = false;
    for r in start.row..=end.row {
        let Some((line, meta)) = row(r) else {
            break;
        };
        let from = if r == start.row { start.col } else { 0 };
        let to = if r == end.row { end.col } else { usize::MAX };
        let Some((text, code)) = row_slice(line, meta, code_bg, from, to) else {
            prev_emitted = false;
            continue;
        };
        match lines.last_mut() {
            Some((last, _)) if meta.continuation && prev_emitted => {
                if meta.joins_with_space && !last.is_empty() && !text.is_empty() {
                    last.push(' ');
                }
                last.push_str(&text);
            }
            _ => lines.push((text, code)),
        }
        prev_emitted = true;
    }

    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    let mut prev_blank = false;
    for (text, code) in &lines {
        let blank = text.is_empty();
        if blank && !code && (prev_blank || out.is_empty()) {
            continue;
        }
        out.push(text);
        prev_blank = blank && !code;
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// Display columns (inclusive) of the word under `col`: a run of non-space characters
/// that are not frame glyphs, so paths and URLs are picked whole.
pub fn word_bounds(line: &Line<'_>, col: usize) -> Option<(usize, usize)> {
    let cells = row_cells(line);
    let is_word = |c: &RowCell| !c.ch.is_whitespace() && !is_decoration(c.ch);
    let hit = cells
        .iter()
        .position(|c| col >= c.col && col < c.col + c.width.max(1))?;
    if !is_word(&cells[hit]) {
        return None;
    }
    let mut lo = hit;
    while lo > 0 && is_word(&cells[lo - 1]) {
        lo -= 1;
    }
    let mut hi = hit;
    while hi + 1 < cells.len() && is_word(&cells[hi + 1]) {
        hi += 1;
    }
    Some((cells[lo].col, cells[hi].col))
}

impl ChatRenderCache {
    /// Wrapped transcript row `idx` (history rows, then the live tail of the last frame).
    pub fn row(&self, idx: usize) -> Option<(&Line<'static>, WrapMeta)> {
        let hist = self.wrapped_history.len();
        if idx < hist {
            let (line, _) = &self.wrapped_history[idx];
            Some((
                line,
                self.history_meta.get(idx).copied().unwrap_or_default(),
            ))
        } else {
            let tail_idx = idx - hist;
            let (line, _) = self.wrapped_tail.get(tail_idx)?;
            Some((
                line,
                self.tail_meta.get(tail_idx).copied().unwrap_or_default(),
            ))
        }
    }

    pub fn row_count(&self) -> usize {
        self.wrapped_history.len() + self.wrapped_tail.len()
    }
}

impl AppState {
    /// Transcript cell under a screen position, clamped into the chat text column (rows
    /// above / below it map to the first / last visible row).
    pub fn chat_pos_at(&self, col: u16, row: u16) -> Option<ChatPos> {
        let area = self.last_chat_area.get();
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let total = self.chat_cache.borrow().row_count();
        if total == 0 {
            return None;
        }
        let top = self.last_chat_top.get();
        let rel_row = row
            .clamp(area.y, area.y + area.height - 1)
            .saturating_sub(area.y);
        let abs_row = (top + usize::from(rel_row)).min(total - 1);
        let rel_col = col
            .clamp(area.x, area.x + area.width - 1)
            .saturating_sub(area.x);
        Some(ChatPos {
            row: abs_row,
            col: usize::from(rel_col),
        })
    }

    fn new_selection(&self, pos: ChatPos) -> ChatSelection {
        ChatSelection {
            session_id: self.active_session_id(),
            wrap_width: self.last_chat_wrap_width.get(),
            window_start: self.active_history_window().map(|w| w.start_seq),
            anchor: pos,
            head: pos,
            dragging: false,
            active: false,
            pending_click: None,
            pointer_row: None,
            last_autoscroll: None,
        }
    }

    /// The selection still refers to the transcript on screen.
    pub fn chat_selection_is_current(&self, sel: &ChatSelection) -> bool {
        sel.session_id == self.active_session_id()
            && sel.wrap_width == self.last_chat_wrap_width.get()
            && sel.window_start == self.active_history_window().map(|w| w.start_seq)
    }

    /// Active, current selection (what is highlighted and would be copied).
    pub fn visible_chat_selection(&self) -> Option<&ChatSelection> {
        self.chat_selection
            .as_ref()
            .filter(|s| s.active && self.chat_selection_is_current(s))
    }

    /// Mouse press in the chat: anchors a new selection.
    pub fn begin_chat_selection(&mut self, pos: ChatPos, pending_click: Option<ChatRowTarget>) {
        let mut sel = self.new_selection(pos);
        sel.dragging = true;
        sel.pending_click = pending_click;
        self.chat_selection = Some(sel);
    }

    /// Mouse drag: moves the selection head; past the top / bottom edge the transcript
    /// scrolls (here once, then on every tick while the pointer stays there).
    pub fn drag_chat_selection(&mut self, col: u16, row: u16) {
        let Some(pos) = self.chat_pos_at(col, row) else {
            return;
        };
        let Some(sel) = self.chat_selection.as_mut() else {
            return;
        };
        if !sel.dragging {
            return;
        }
        sel.pointer_row = Some(row);
        sel.head = pos;
        if sel.head != sel.anchor {
            sel.active = true;
            sel.pending_click = None;
        }
        self.autoscroll_chat_selection(Instant::now());
    }

    /// Scrolls one row while a drag holds the pointer above or below the chat column.
    pub fn autoscroll_chat_selection(&mut self, now: Instant) {
        let area = self.last_chat_area.get();
        let Some(sel) = self.chat_selection.as_ref() else {
            return;
        };
        let Some(pointer_row) = sel.pointer_row else {
            return;
        };
        if !sel.dragging || area.height == 0 {
            return;
        }
        if sel
            .last_autoscroll
            .is_some_and(|t| now.saturating_duration_since(t) < AUTOSCROLL_EVERY)
        {
            return;
        }
        let up = pointer_row < area.y;
        let down = pointer_row >= area.y.saturating_add(area.height);
        if !up && !down {
            return;
        }
        let total = self.chat_cache.borrow().row_count();
        let height = usize::from(area.height);
        let max_scroll = usize::from(self.last_max_scroll.get());
        if up {
            self.scroll_up(1);
        } else {
            self.scroll_down(1);
        }
        let offset = usize::from(self.scroll_offset);
        let top = max_scroll.saturating_sub(offset);
        self.last_chat_top.set(top);
        let edge_row = if up {
            top
        } else {
            (top + height)
                .saturating_sub(1)
                .min(total.saturating_sub(1))
        };
        if let Some(sel) = self.chat_selection.as_mut() {
            sel.last_autoscroll = Some(now);
            sel.head.row = edge_row;
            sel.head.col = if up { 0 } else { usize::MAX / 2 };
            if sel.head != sel.anchor {
                sel.active = true;
                sel.pending_click = None;
            }
        }
    }

    /// Mouse release: ends the drag. Returns the selected text when something was selected.
    pub fn finish_chat_selection(&mut self) -> Option<String> {
        let sel = self.chat_selection.as_mut()?;
        if !sel.dragging {
            return None;
        }
        sel.dragging = false;
        sel.pointer_row = None;
        if !sel.active {
            return None;
        }
        self.chat_selection_text()
    }

    /// Selects the word under `pos` (double click). Returns its text.
    pub fn select_chat_word(&mut self, pos: ChatPos) -> Option<String> {
        let bounds = {
            let cache = self.chat_cache.borrow();
            let (line, _) = cache.row(pos.row)?;
            word_bounds(line, pos.col)?
        };
        let mut sel = self.new_selection(ChatPos {
            row: pos.row,
            col: bounds.0,
        });
        sel.head = ChatPos {
            row: pos.row,
            col: bounds.1,
        };
        sel.active = true;
        self.chat_selection = Some(sel);
        self.chat_selection_text()
    }

    /// Selects the whole source line under `pos`, across its wrapped rows (triple click).
    pub fn select_chat_line(&mut self, pos: ChatPos) -> Option<String> {
        let (first, last) = {
            let cache = self.chat_cache.borrow();
            let (_, meta) = cache.row(pos.row)?;
            let mut first = pos.row;
            let mut meta = meta;
            while meta.continuation && first > 0 {
                first -= 1;
                meta = cache.row(first).map(|(_, m)| m).unwrap_or_default();
            }
            let mut last = pos.row;
            while cache.row(last + 1).is_some_and(|(_, m)| m.continuation) {
                last += 1;
            }
            (first, last)
        };
        let mut sel = self.new_selection(ChatPos { row: first, col: 0 });
        sel.head = ChatPos {
            row: last,
            col: usize::MAX / 2,
        };
        sel.active = true;
        self.chat_selection = Some(sel);
        self.chat_selection_text()
    }

    /// Plain text of the current selection.
    pub fn chat_selection_text(&self) -> Option<String> {
        let sel = self.visible_chat_selection()?;
        let (start, end) = sel.range();
        let cache = self.chat_cache.borrow();
        let text = selection_text(|r| cache.row(r), start, end, self.theme.code_bg);
        (!text.is_empty()).then_some(text)
    }

    /// Drops the selection (Esc, a click, or a new press).
    pub fn clear_chat_selection(&mut self) -> bool {
        self.chat_selection.take().is_some_and(|s| s.active)
    }
}
