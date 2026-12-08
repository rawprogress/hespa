//! Exact Unicode-width soft-wrap layout engine, 5-line viewport scrolling,
//! and visual Up/Down cursor navigation for the TUI Composer.

use unicode_width::UnicodeWidthChar;

/// Maximum number of visible text lines inside the composer box before vertical scrolling kicks in.
pub const COMPOSER_MAX_VISIBLE_LINES: usize = 5;

/// A single soft-wrapped visual line inside the composer viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerVisualLine {
    /// Start char index in the source composer string (inclusive).
    pub start_char: usize,
    /// End char index in the source composer string (exclusive, excluding trailing `\n`).
    pub end_char: usize,
    /// Display text for this visual line.
    pub text: String,
}

/// Complete visual layout of the composer buffer for a given inner box width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerLayout {
    pub lines: Vec<ComposerVisualLine>,
    pub cursor_row: usize,
    pub cursor_col: u16,
}

/// Computes exact soft-wrapped visual lines and maps `cursor_char` to `(cursor_row, cursor_col)`.
///
/// Reserves 1 display column for the cursor cell when `inner_width >= 2` so the cursor always
/// stays cleanly inside the composer inner rect without overflowing the border.
pub fn layout_composer(text: &str, cursor_char: usize, inner_width: usize) -> ComposerLayout {
    let wrap_w = if inner_width >= 2 { inner_width - 1 } else { 1 };

    let chars: Vec<char> = text.chars().collect();
    let total_chars = chars.len();
    let clamped_cursor = cursor_char.min(total_chars);

    let mut lines: Vec<ComposerVisualLine> = Vec::new();
    let mut seg_start = 0usize;

    // Process each hard line separated by `\n`.
    loop {
        let mut hard_end = seg_start;
        while hard_end < total_chars && chars[hard_end] != '\n' {
            hard_end += 1;
        }

        if seg_start == hard_end {
            lines.push(ComposerVisualLine {
                start_char: seg_start,
                end_char: seg_start,
                text: String::new(),
            });
        } else {
            let mut cursor = seg_start;
            while cursor < hard_end {
                let mut cur_w = 0usize;
                let mut end = cursor;
                let mut last_space: Option<usize> = None;

                while end < hard_end {
                    let ch = chars[end];
                    let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                    if cur_w + cw > wrap_w {
                        break;
                    }
                    cur_w += cw;
                    if ch.is_whitespace() && end > cursor {
                        last_space = Some(end);
                    }
                    end += 1;
                }

                if end == cursor {
                    // Single wide glyph wider than wrap_w: advance by 1 char to guarantee progress.
                    end = (cursor + 1).min(hard_end);
                } else if end < hard_end
                    && let Some(space_idx) = last_space
                    && space_idx > cursor
                {
                    let has_non_ws = chars[cursor..space_idx].iter().any(|c| !c.is_whitespace());
                    if has_non_ws {
                        end = space_idx + 1;
                    }
                }

                let line_text: String = chars[cursor..end].iter().collect();
                lines.push(ComposerVisualLine {
                    start_char: cursor,
                    end_char: end,
                    text: line_text,
                });
                cursor = end;
            }
        }

        if hard_end < total_chars {
            // Advance past `\n`.
            seg_start = hard_end + 1;
        } else {
            break;
        }
    }

    if lines.is_empty() {
        lines.push(ComposerVisualLine {
            start_char: 0,
            end_char: 0,
            text: String::new(),
        });
    }

    // Locate `(cursor_row, cursor_col)` accurately across soft-wrap & hard-newline boundaries.
    let mut cursor_row = lines.len().saturating_sub(1);
    let mut cursor_col = 0u16;

    for (idx, line) in lines.iter().enumerate() {
        if clamped_cursor >= line.start_char && clamped_cursor <= line.end_char {
            // If cursor sits right at a soft-wrap boundary (`line.end_char == next.start_char`),
            // place it at column 0 of the next visual line so typing flows naturally.
            if clamped_cursor == line.end_char
                && let Some(next_line) = lines.get(idx + 1)
                && next_line.start_char == clamped_cursor
            {
                continue;
            }
            cursor_row = idx;
            let col_w: usize = chars[line.start_char..clamped_cursor]
                .iter()
                .map(|c| UnicodeWidthChar::width(*c).unwrap_or(0))
                .sum();
            cursor_col = col_w.min(inner_width.saturating_sub(1)) as u16;
            break;
        }
    }

    ComposerLayout {
        lines,
        cursor_row,
        cursor_col,
    }
}

/// Maps a target `(row, target_col)` back to the closest char index inside `layout.lines[row]`.
pub fn char_index_for_visual_col(
    text: &str,
    layout: &ComposerLayout,
    row: usize,
    target_col: u16,
) -> usize {
    let Some(line) = layout.lines.get(row) else {
        return text.chars().count();
    };
    let chars: Vec<char> = text.chars().collect();
    let target = target_col as usize;
    let mut col_w = 0usize;
    let mut best_char = line.start_char;

    // Avoid landing past the last char of a soft-wrapped line (which aliases next line col 0).
    let is_soft_wrapped = layout
        .lines
        .get(row + 1)
        .is_some_and(|next| next.start_char == line.end_char);
    let max_char = if is_soft_wrapped && line.end_char > line.start_char {
        line.end_char - 1
    } else {
        line.end_char
    };

    for (idx, ch) in chars[line.start_char..max_char].iter().enumerate() {
        let cw = UnicodeWidthChar::width(*ch).unwrap_or(0);
        if col_w + cw > target {
            break;
        }
        col_w += cw;
        best_char = line.start_char + idx + 1;
    }

    best_char
}
