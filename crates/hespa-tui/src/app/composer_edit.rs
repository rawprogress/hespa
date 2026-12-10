use super::*;

impl AppState {
    pub fn composer_insert_char(&mut self, c: char) {
        let byte_idx = char_to_byte_idx(&self.composer, self.composer_cursor);
        self.composer.insert(byte_idx, c);
        self.composer_cursor += 1;
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    /// Inserts a pasted string at `composer_cursor`, normalizing `\r\n` and `\r` to `\n`.
    pub fn composer_insert_str(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() {
            return;
        }
        let byte_idx = char_to_byte_idx(&self.composer, self.composer_cursor);
        self.composer.insert_str(byte_idx, &normalized);
        self.composer_cursor += normalized.chars().count();
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    /// Inserts pasted text into the composer, collapsing large multi-line or long
    /// pastes into a compact inline `[Pasted text #N +L lines]` token so the input
    /// box never overflows. Returns `Some(token)` when collapsed.
    pub fn composer_paste_text(&mut self, text: &str) -> Option<String> {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let line_count = normalized.lines().count().max(1);
        let char_count = normalized.chars().count();
        if line_count >= PASTE_COLLAPSE_MIN_LINES || char_count >= PASTE_COLLAPSE_MIN_CHARS {
            let id = self.composer_next_paste_id;
            self.composer_next_paste_id = self.composer_next_paste_id.saturating_add(1);
            let token = if line_count > 1 {
                format!("[Pasted text #{id} +{line_count} lines]")
            } else {
                format!("[Pasted text #{id} · {char_count} chars]")
            };
            self.composer_pasted_blocks.push(PastedTextBlock {
                id,
                token: token.clone(),
                text: normalized,
            });
            self.composer_insert_str(&token);
            Some(token)
        } else {
            self.composer_insert_str(&normalized);
            None
        }
    }

    /// Expands all `[Pasted text #N ...]` tokens in `input` back into their full
    /// original pasted text before sending a message to the daemon.
    pub fn composer_expand_pasted_text(&self, input: &str) -> String {
        if self.composer_pasted_blocks.is_empty() {
            return input.to_owned();
        }
        let mut expanded = input.to_owned();
        for block in &self.composer_pasted_blocks {
            if expanded.contains(&block.token) {
                expanded = expanded.replace(&block.token, &block.text);
            }
        }
        expanded
    }

    /// Replaces the char range `[start..end]` in the composer and moves cursor to the end of replacement.
    pub fn composer_replace_char_range(&mut self, start: usize, end: usize, replacement: &str) {
        let start_b = char_to_byte_idx(&self.composer, start);
        let end_b = char_to_byte_idx(&self.composer, end);
        self.composer.replace_range(start_b..end_b, replacement);
        self.composer_cursor = start + replacement.chars().count();
        self.composer_history_idx = None;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_set(&mut self, text: &str) {
        self.composer = text.to_owned();
        self.composer_cursor = self.composer.chars().count();
        self.composer_history_idx = None;
        self.slash_selected = 0;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    /// Removes a `\` directly before the cursor and returns true, so Enter can insert a newline
    /// instead of submitting (works on terminals that cannot distinguish Shift+Enter).
    pub fn composer_take_backslash_before_cursor(&mut self) -> bool {
        if self.composer_cursor == 0 {
            return false;
        }
        let start = char_to_byte_idx(&self.composer, self.composer_cursor - 1);
        let end = char_to_byte_idx(&self.composer, self.composer_cursor);
        if &self.composer[start..end] != "\\" {
            return false;
        }
        self.composer.replace_range(start..end, "");
        self.composer_cursor -= 1;
        true
    }

    pub fn composer_backspace(&mut self) {
        if self.composer_cursor == 0 {
            return;
        }
        let end = char_to_byte_idx(&self.composer, self.composer_cursor);
        let prefix = &self.composer[..end];
        if let Some(pos) = self
            .composer_pasted_blocks
            .iter()
            .position(|b| prefix.ends_with(&b.token))
        {
            let block = self.composer_pasted_blocks.remove(pos);
            let token_chars = block.token.chars().count();
            let start = end.saturating_sub(block.token.len());
            self.composer.replace_range(start..end, "");
            self.composer_cursor = self.composer_cursor.saturating_sub(token_chars);
            self.composer_history_idx = None;
            self.slash_popup_dismissed = false;
            self.slash_selected = 0;
            self.context_ref_dismissed = false;
            self.context_ref_selected = 0;
            self.sync_composer_scroll();
            return;
        }
        let start = char_to_byte_idx(&self.composer, self.composer_cursor - 1);
        self.composer.replace_range(start..end, "");
        self.composer_cursor -= 1;
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_delete(&mut self) {
        let total = self.composer.chars().count();
        if self.composer_cursor >= total {
            return;
        }
        let start = char_to_byte_idx(&self.composer, self.composer_cursor);
        let end = char_to_byte_idx(&self.composer, self.composer_cursor + 1);
        self.composer.replace_range(start..end, "");
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_delete_word(&mut self) {
        if self.composer_cursor == 0 {
            return;
        }
        let chars: Vec<char> = self.composer.chars().collect();
        let mut idx = self.composer_cursor;
        while idx > 0 && chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        while idx > 0 && !chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        let start = char_to_byte_idx(&self.composer, idx);
        let end = char_to_byte_idx(&self.composer, self.composer_cursor);
        self.composer.replace_range(start..end, "");
        self.composer_cursor = idx;
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_clear(&mut self) {
        self.composer.clear();
        self.composer_cursor = 0;
        self.composer_scroll = 0;
        self.composer_pasted_blocks.clear();
        self.composer_next_paste_id = 1;
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
    }

    pub fn composer_move_left(&mut self) {
        self.composer_cursor = self.composer_cursor.saturating_sub(1);
        self.sync_composer_scroll();
    }

    pub fn composer_move_right(&mut self) {
        let total = self.composer.chars().count();
        if self.composer_cursor < total {
            self.composer_cursor += 1;
        }
        self.sync_composer_scroll();
    }

    pub fn composer_home(&mut self) {
        self.composer_cursor = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_end(&mut self) {
        self.composer_cursor = self.composer.chars().count();
        self.sync_composer_scroll();
    }

    /// Records a sent message in composer input history (deduplicating consecutive repeats).
    pub fn composer_push_history(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.composer_history.last().map(String::as_str) != Some(trimmed) {
            self.composer_history.push(trimmed.to_owned());
            if self.composer_history.len() > 100 {
                self.composer_history.remove(0);
            }
        }
        self.composer_history_idx = None;
        self.composer_history_draft.clear();
    }

    /// Keeps `composer_scroll` clamped so the cursor's visual row is always inside
    /// `composer_scroll .. composer_scroll + COMPOSER_MAX_VISIBLE_LINES`.
    pub fn sync_composer_scroll(&mut self) {
        let width = self.last_composer_inner_width.get().max(1) as usize;
        let layout = layout_composer(&self.composer, self.composer_cursor, width);
        let total = layout.lines.len();
        let max_scroll = total.saturating_sub(COMPOSER_MAX_VISIBLE_LINES);
        if self.composer_scroll > max_scroll {
            self.composer_scroll = max_scroll;
        }
        if layout.cursor_row < self.composer_scroll {
            self.composer_scroll = layout.cursor_row;
        } else if layout.cursor_row >= self.composer_scroll + COMPOSER_MAX_VISIBLE_LINES {
            self.composer_scroll = layout.cursor_row + 1 - COMPOSER_MAX_VISIBLE_LINES;
        }
    }

    /// Moves the cursor one visual line up across wrapped/newline rows, scrolling if needed.
    /// When already on visual row `0` (or composer is empty), recalls previous input history.
    pub fn composer_move_up(&mut self) {
        let width = self.last_composer_inner_width.get().max(1) as usize;
        let layout = layout_composer(&self.composer, self.composer_cursor, width);
        if !self.composer.is_empty() && layout.cursor_row > 0 {
            let target_row = layout.cursor_row - 1;
            self.composer_cursor =
                char_index_for_visual_col(&self.composer, &layout, target_row, layout.cursor_col);
            self.sync_composer_scroll();
            return;
        }
        if self.composer_history.is_empty() {
            return;
        }
        let next_idx = match self.composer_history_idx {
            None => {
                self.composer_history_draft = self.composer.clone();
                self.composer_history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.composer_history_idx = Some(next_idx);
        self.composer = self.composer_history[next_idx].clone();
        self.composer_cursor = self.composer.chars().count();
        self.slash_popup_dismissed = true;
        self.context_ref_dismissed = true;
        self.sync_composer_scroll();
    }

    /// Moves the cursor one visual line down across wrapped/newline rows, scrolling if needed.
    /// When already on the last visual row (or composer is empty), navigates forward in history.
    pub fn composer_move_down(&mut self) {
        let width = self.last_composer_inner_width.get().max(1) as usize;
        let layout = layout_composer(&self.composer, self.composer_cursor, width);
        let last_row = layout.lines.len().saturating_sub(1);
        if !self.composer.is_empty() && layout.cursor_row < last_row {
            let target_row = layout.cursor_row + 1;
            self.composer_cursor =
                char_index_for_visual_col(&self.composer, &layout, target_row, layout.cursor_col);
            self.sync_composer_scroll();
            return;
        }
        let Some(idx) = self.composer_history_idx else {
            return;
        };
        if idx + 1 < self.composer_history.len() {
            let next_idx = idx + 1;
            self.composer_history_idx = Some(next_idx);
            self.composer = self.composer_history[next_idx].clone();
        } else {
            self.composer_history_idx = None;
            self.composer = std::mem::take(&mut self.composer_history_draft);
        }
        self.composer_cursor = self.composer.chars().count();
        self.slash_popup_dismissed = true;
        self.context_ref_dismissed = true;
        self.sync_composer_scroll();
    }
}
