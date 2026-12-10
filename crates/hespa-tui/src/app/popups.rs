use super::*;

impl AppState {
    /// Opens the compact Bot & Thread switcher modal (`Ctrl+T` / `/bots` / narrow `<88` header pill).
    pub fn open_bot_switcher(&mut self) {
        let items = self.filtered_bot_switcher_items("");
        let selected = items.iter().position(|it| it.is_active).unwrap_or(0);
        self.modal = Modal::BotSwitcher {
            query: String::new(),
            selected,
        };
    }

    /// Returns flattened, optionally filtered bots & threads for `Modal::BotSwitcher`.
    pub fn filtered_bot_switcher_items(&self, query: &str) -> Vec<BotSwitcherItem> {
        let needle = query.trim().to_ascii_lowercase();
        let mut out = Vec::new();
        for (bot_idx, bot) in self.bots.iter().enumerate() {
            let eng = engine_short_tag(bot.engine);
            let sessions = self.sessions_by_bot.get(&bot.id);
            let bot_active = bot_idx == self.selected_bot_idx && self.active_remote.is_none();
            let bot_matches = needle.is_empty()
                || bot.name.to_ascii_lowercase().contains(&needle)
                || eng.contains(&needle);
            if bot_matches {
                let first_sid = sessions.and_then(|s| s.first()).map(|s| s.id);
                out.push(BotSwitcherItem {
                    bot_idx,
                    bot_id: bot.id,
                    session_id: first_sid,
                    label: bot.name.clone(),
                    meta: format!("{eng} · {} threads", sessions.map_or(0, Vec::len)),
                    is_active: bot_active && self.selected_session_id == first_sid,
                });
            }
            if let Some(list) = sessions {
                for sess in list.iter().skip(1) {
                    let hay = format!("{} {}", bot.name, sess.title).to_ascii_lowercase();
                    if needle.is_empty() || hay.contains(&needle) {
                        out.push(BotSwitcherItem {
                            bot_idx,
                            bot_id: bot.id,
                            session_id: Some(sess.id),
                            label: format!("  └ {}", sess.title),
                            meta: if sess.worktree_path.is_some() {
                                format!("{} · ⎇ worktree", bot.name)
                            } else {
                                bot.name.clone()
                            },
                            is_active: bot_active && self.selected_session_id == Some(sess.id),
                        });
                    }
                }
            }
        }
        out
    }
}

impl AppState {
    /// Matching items for the inline `@`-ContextRef autocomplete popup in the Composer.
    pub fn context_ref_popup_matches(&self) -> Vec<ContextRefSuggestion> {
        if self.modal != Modal::None
            || self.focus != Focus::Composer
            || self.context_ref_dismissed
            || self.slash_popup_active()
        {
            return Vec::new();
        }
        let Some((_, _, token)) = extract_at_ref_token(&self.composer, self.composer_cursor) else {
            return Vec::new();
        };
        let needle = token.to_ascii_lowercase();
        let mut combined = builtin_context_refs();
        for item in &self.context_ref_suggestions {
            if !combined
                .iter()
                .any(|existing| existing.token.eq_ignore_ascii_case(&item.token))
            {
                combined.push(item.clone());
            }
        }
        if needle == "@" {
            return combined;
        }
        let bare = needle.trim_start_matches('@');
        let mut scored: Vec<(i32, usize, ContextRefSuggestion)> = Vec::new();
        for (idx, item) in combined.into_iter().enumerate() {
            let tok_low = item.token.to_ascii_lowercase();
            let tok_bare = tok_low.trim_start_matches('@');
            if tok_low == needle {
                scored.push((300, idx, item));
            } else if tok_low.starts_with(&needle) || tok_bare.starts_with(bare) {
                scored.push((200, idx, item));
            } else if tok_low.contains(bare) || item.label.to_ascii_lowercase().contains(bare) {
                scored.push((120, idx, item));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, item)| item).collect()
    }

    /// Whether the floating `@`-ContextRef autocomplete popup is currently visible.
    pub fn context_ref_popup_active(&self) -> bool {
        !self.context_ref_popup_matches().is_empty()
    }
}

impl AppState {
    /// Matching commands for the floating Slash-Command Autocomplete Popup
    /// (both Hespa harness commands and native Claude Code commands/skills).
    pub fn slash_popup_matches(&self) -> Vec<SlashPopupItem> {
        if self.modal != Modal::None || self.focus != Focus::Composer || self.slash_popup_dismissed
        {
            return Vec::new();
        }
        let input = &self.composer;
        if !input.starts_with('/') || input.contains('\n') {
            return Vec::new();
        }
        let needle = input.to_ascii_lowercase();
        if needle.contains(' ') && !SLASH_COMMANDS.iter().any(|c| c.name.starts_with(&needle)) {
            return Vec::new();
        }

        let mut all: Vec<SlashPopupItem> = SLASH_COMMANDS
            .iter()
            .map(|c| SlashPopupItem {
                name: c.name.to_owned(),
                tooltip: c.tooltip.to_owned(),
                takes_arg: c.takes_arg,
                from_engine: false,
            })
            .collect();

        if !self.engine_slash_commands.is_empty() {
            for cmd in &self.engine_slash_commands {
                let slash_name = if cmd.name.starts_with('/') {
                    cmd.name.clone()
                } else {
                    format!("/{}", cmd.name)
                };
                if all
                    .iter()
                    .any(|existing| existing.name.eq_ignore_ascii_case(&slash_name))
                {
                    continue;
                }
                let tooltip = if cmd.description.trim().is_empty() {
                    "Claude Code command".to_owned()
                } else {
                    cmd.description.clone()
                };
                all.push(SlashPopupItem {
                    name: slash_name,
                    tooltip,
                    takes_arg: !cmd.argument_hint.trim().is_empty(),
                    from_engine: true,
                });
            }
        } else {
            for (name, desc, takes_arg) in DEFAULT_CLAUDE_COMMANDS {
                let slash_name = format!("/{name}");
                if all
                    .iter()
                    .any(|existing| existing.name.eq_ignore_ascii_case(&slash_name))
                {
                    continue;
                }
                all.push(SlashPopupItem {
                    name: slash_name,
                    tooltip: (*desc).to_owned(),
                    takes_arg: *takes_arg,
                    from_engine: true,
                });
            }
        }

        if needle == "/" {
            return all;
        }
        let bare = needle.trim_start_matches('/');
        let mut scored: Vec<(i32, usize, SlashPopupItem)> = Vec::new();
        for (idx, item) in all.into_iter().enumerate() {
            let name_low = item.name.to_ascii_lowercase();
            let name_bare = name_low.trim_start_matches('/');
            if name_low == needle {
                scored.push((300, idx, item));
            } else if name_bare.starts_with(bare) {
                scored.push((200, idx, item));
            } else if !needle.contains(' ') && name_bare.contains(bare) {
                scored.push((120, idx, item));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, item)| item).collect()
    }

    /// Whether the floating Slash-Command Autocomplete Popup is currently visible.
    pub fn slash_popup_active(&self) -> bool {
        !self.slash_popup_matches().is_empty()
    }
}
