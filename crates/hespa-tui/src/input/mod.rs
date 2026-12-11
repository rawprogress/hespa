//! Keyboard, mouse, and bracketed-paste input handlers with 100% macOS-native ergonomics.

mod actions;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod cockpit_tests;
#[cfg(test)]
mod config_issues_tests;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod delivery_tests;
#[cfg(test)]
mod maintenance_tests;
mod modals_catalog;
mod modals_channels;
mod modals_cockpit;
mod modals_config;
mod modals_core;
mod modals_devices;
mod modals_endpoint;
pub(crate) use modals_endpoint::pending_key_frame;
mod modals_evo;
mod modals_hub;
mod modals_identity;
pub(crate) mod modals_image;
mod modals_maintenance;
mod modals_pager;
mod modals_playbooks;
mod modals_prompts;
mod modals_update;
mod modals_v03;
mod modals_v04;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use hespa_proto::{ClientFrame, PermissionBehavior};
use modals_prompts::{handle_prompt_bar_key, handle_prompt_modal_click, run_bar_action};
use tokio::sync::mpsc;

use actions::{
    activate_empty_action, activate_sidebar_entry, activate_top_nav_tab, copy_chat_selection,
    copy_code_block_by_idx, copy_last_reply, cycle_active_bot_mode, execute_slash_command,
    open_create_thread_modal, open_delete_session_modal, open_deliverable_path, open_menu,
    open_postfach, open_rename_session_modal, open_search_modal, paste_from_clipboard,
    send_engine_slash_command, send_permission_decision, send_user_message, toggle_archive_session,
    toggle_inbox_mode, toggle_mouse_capture, toggle_pin_session, toggle_sidebar,
};
use modals_core::handle_modal_key;
use modals_v04::kanban_move_vertical;

use crate::app::{
    AppState, ChatRowTarget, EvolutionTab, Focus, HooksModalMode, HostsModalMode,
    KanbanDetailInputMode, KanbanModalMode, KnowledgeModalMode, LibraryModalMode, MemoryModalMode,
    Modal, PlaybookModalMode, PlaybookModalTab, RoomsModalMode, SidebarEntry,
    attachment_from_disk_path, extract_at_ref_token, fuzzy_filter_commands,
    parse_pasted_file_paths, parse_slash_command,
};

/// Inserts bracketed-paste text cleanly without triggering send.
/// True for the key chords that insert a newline instead of submitting: Shift+Enter and
/// Alt/Option+Enter. Shift+Enter only reaches us on terminals that report modifiers on Enter
/// (keyboard enhancement, see `lib.rs`); Alt+Enter works on nearly every terminal. Ctrl+J is
/// handled separately because it arrives as `Char('j')` in raw mode.
pub(crate) fn is_newline_enter(key: &KeyEvent) -> bool {
    key.code == KeyCode::Enter
        && key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT)
}

pub fn handle_paste(text: &str, state: &mut AppState) {
    let single_line = text.replace("\r\n", " ").replace(['\n', '\r'], " ");
    match &mut state.modal {
        Modal::None => {
            if let Some(draft) = &mut state.permission_reject {
                draft.reason.push_str(&single_line);
            } else {
                state.focus = Focus::Composer;
                state.last_key_at = Some(std::time::Instant::now());
                if let Some(paths) = parse_pasted_file_paths(text) {
                    let atts = paths.iter().map(|p| attachment_from_disk_path(p)).collect();
                    let msg = state.queue_attachments(atts);
                    state.status_banner = Some(msg);
                } else if let Some(tok) = state.composer_paste_text(text) {
                    state.status_banner = Some(format!("Collapsed {tok}"));
                }
            }
        }
        Modal::Onboarding {
            step,
            name,
            workspace,
            workspace_custom,
            field,
            ..
        } if *step == 1 => match *field {
            0 => name.push_str(&single_line),
            1 => {
                workspace.push_str(&single_line);
                *workspace_custom = true;
            }
            _ => {}
        },
        Modal::CreateBot {
            name,
            workspace,
            workspace_custom,
            persona,
            acp_agent,
            field,
            ..
        } => match *field {
            0 => name.push_str(&single_line),
            1 => {
                workspace.push_str(&single_line);
                *workspace_custom = true;
            }
            3 => persona.push_str(&single_line),
            6 => acp_agent.push_str(&single_line),
            _ => {}
        },
        Modal::EditBot {
            persona,
            acp_agent,
            field,
            ..
        } => match *field {
            1 => persona.push_str(&single_line),
            7 => acp_agent.push_str(&single_line),
            _ => {}
        },
        Modal::CreateThread { title, .. }
        | Modal::ForkSession { title }
        | Modal::RenameSession { title, .. } => {
            title.push_str(&single_line);
        }
        Modal::Search { query, .. } => {
            query.push_str(&single_line);
            state.search_hits.clear();
        }
        Modal::CommandPalette { query, selected } | Modal::BotSwitcher { query, selected } => {
            query.push_str(&single_line);
            *selected = 0;
        }
        Modal::Knowledge {
            query,
            selected,
            mode,
            ..
        } => match mode {
            KnowledgeModalMode::Filter => {
                query.push_str(&single_line);
                *selected = 0;
            }
            KnowledgeModalMode::Edit {
                name,
                content,
                field,
                ..
            } => {
                if *field == 0 {
                    name.push_str(&single_line);
                } else {
                    content.push_str(&text.replace("\r\n", "\n").replace('\r', "\n"));
                }
            }
            KnowledgeModalMode::Browse => {}
        },
        Modal::CreateJob {
            name,
            spec,
            pre_check_cmd,
            prompt,
            action_idx,
            action_arg,
            active_hours,
            deliver_to,
            timezone,
            field,
            ..
        } => match *field {
            0 => name.push_str(&single_line),
            2 => spec.push_str(&single_line),
            3 => pre_check_cmd.push_str(&single_line),
            4 => {
                if crate::app::JOB_ACTION_CHOICES
                    .get(*action_idx)
                    .is_some_and(|c| c.uses_prompt())
                {
                    prompt.push_str(&single_line);
                } else {
                    action_arg.push_str(&single_line);
                }
            }
            8 => active_hours.push_str(&single_line),
            9 => deliver_to.push_str(&single_line),
            10 => timezone.push_str(&single_line),
            _ => {}
        },
        Modal::Memory {
            query,
            selected,
            mode,
            ..
        } => match mode {
            MemoryModalMode::Filter => {
                query.push_str(&single_line);
                *selected = 0;
            }
            MemoryModalMode::Remember {
                subject,
                predicate,
                object,
                field,
                ..
            } => match *field {
                0 => subject.push_str(&single_line),
                1 => predicate.push_str(&single_line),
                2 => object.push_str(&single_line),
                _ => {}
            },
            MemoryModalMode::Browse
            | MemoryModalMode::History { .. }
            | MemoryModalMode::Review { .. }
            | MemoryModalMode::ConfirmForget { .. } => {}
        },
        Modal::Rooms { input, mode, .. } => match mode {
            RoomsModalMode::Chat => input.push_str(&single_line),
            RoomsModalMode::Create {
                name, focus_bots, ..
            } if !*focus_bots => name.push_str(&single_line),
            RoomsModalMode::Create { .. } => {}
        },
        Modal::Library { mode, .. } => match mode {
            LibraryModalMode::Create {
                name,
                description,
                content,
                field,
                ..
            } => match *field {
                1 => name.push_str(&single_line),
                2 => description.push_str(&single_line),
                3 => content.push_str(&single_line),
                _ => {}
            },
            LibraryModalMode::Install {
                source_url,
                pinned_sha,
                field,
            } => match *field {
                0 => source_url.push_str(&single_line),
                1 => pinned_sha.push_str(&single_line),
                _ => {}
            },
            LibraryModalMode::Browse | LibraryModalMode::Catalog { .. } => {}
        },
        Modal::Hosts { mode, .. } => match mode {
            HostsModalMode::AddHost {
                name,
                ws_url,
                tailscale_name,
                auth_token_env,
                field,
            } => match *field {
                0 => name.push_str(&single_line),
                1 => ws_url.push_str(&single_line),
                2 => tailscale_name.push_str(&single_line),
                3 => auth_token_env.push_str(&single_line),
                _ => {}
            },
            HostsModalMode::SetAuth { auth_token_env, .. } => {
                auth_token_env.push_str(&single_line);
            }
            HostsModalMode::SendMessage {
                bot_name,
                text,
                field,
                ..
            } => match *field {
                0 => bot_name.push_str(&single_line),
                1 => text.push_str(&single_line),
                _ => {}
            },
            HostsModalMode::Browse => {}
        },
        Modal::Jobs {
            mode: crate::app::JobsModalMode::Scratchpad { content, .. },
            ..
        } => {
            content.push_str(&text.replace("\r\n", "\n").replace('\r', "\n"));
        }
        Modal::ModelPicker { custom, .. } => {
            custom.push_str(&single_line);
        }
        Modal::EndpointBot(_) | Modal::EndpointModels { .. } => {
            modals_endpoint::paste_into_endpoint(state, &single_line);
        }
        Modal::Kanban { mode, .. } => match mode {
            KanbanModalMode::Create {
                title,
                body,
                quality_gate_cmd,
                field,
                ..
            } => match *field {
                0 => title.push_str(&single_line),
                1 => body.push_str(&single_line),
                6 => quality_gate_cmd.push_str(&single_line),
                _ => {}
            },
            KanbanModalMode::PlanEpic { spec, field, .. } if *field == 0 => {
                spec.push_str(&single_line);
            }
            KanbanModalMode::Edit {
                title, body, field, ..
            } => match *field {
                0 => title.push_str(&single_line),
                1 => body.push_str(&single_line),
                _ => {}
            },
            KanbanModalMode::Detail {
                comment_input,
                input_mode,
                ..
            } if *input_mode != KanbanDetailInputMode::None => {
                comment_input.push_str(&text.replace("\r\n", "\n").replace('\r', "\n"));
            }
            KanbanModalMode::Contract { input, .. } => {
                input.push_str(&single_line);
            }
            KanbanModalMode::RejectPlan { feedback, .. } => {
                feedback.push_str(&single_line);
            }
            KanbanModalMode::BoardSettings {
                labels,
                max_review_rounds,
                max_ci_fix_rounds,
                max_conflict_rounds,
                field,
                ..
            } => match *field {
                3 => labels.push_str(&single_line),
                4 => max_review_rounds.extend(single_line.chars().filter(char::is_ascii_digit)),
                5 => max_ci_fix_rounds.extend(single_line.chars().filter(char::is_ascii_digit)),
                7 => max_conflict_rounds.extend(single_line.chars().filter(char::is_ascii_digit)),
                _ => {}
            },
            _ => {}
        },
        Modal::Playbooks { mode, .. } => match mode {
            crate::app::PlaybookModalMode::NewPlaybook { name } => name.push_str(&single_line),
            crate::app::PlaybookModalMode::SearchInput { query, .. } => {
                query.push_str(&single_line);
            }
            crate::app::PlaybookModalMode::IngestInput { target, .. } => {
                target.push_str(&single_line);
            }
            crate::app::PlaybookModalMode::ContributeInput {
                title,
                tags,
                stack,
                body,
                field,
            } => match *field {
                0 => title.push_str(&single_line),
                1 => tags.push_str(&single_line),
                2 => stack.push_str(&single_line),
                _ => body.push_str(&single_line),
            },
            _ => {}
        },
        Modal::DiffView {
            typing_comment,
            comment_input,
            ..
        } if *typing_comment => {
            comment_input.push_str(&single_line);
        }
        Modal::Hooks { mode, .. } => {
            if let HooksModalMode::Create {
                name,
                is_webhook,
                command_or_url,
                secret_env,
                field,
                ..
            } = mode
            {
                match *field {
                    0 => name.push_str(&single_line),
                    2 => command_or_url.push_str(&single_line),
                    3 if *is_webhook => secret_env.push_str(&single_line),
                    _ => {}
                }
            }
        }
        Modal::Evolution {
            creating: true,
            name,
            objective,
            eval_cmd,
            protected_paths,
            focus,
            ..
        } => match *focus {
            0 => name.push_str(&single_line),
            1 => objective.push_str(&single_line),
            2 => eval_cmd.push_str(&single_line),
            _ => protected_paths.push_str(&single_line),
        },
        Modal::Question(draft) if draft.editing => draft.push_str(&single_line),
        Modal::OutputPager(pager) => {
            if let Some(query) = &mut pager.search_input {
                query.push_str(&single_line);
            }
        }
        Modal::PlanReview(draft) => {
            if let Some(feedback) = &mut draft.feedback {
                feedback.push_str(&single_line);
            }
        }
        Modal::NeedsYou {
            input: Some(draft), ..
        } => draft.text.push_str(&single_line),
        Modal::NeedsYou { input: None, .. }
        | Modal::Mission { .. }
        | Modal::ConfigIssues { .. }
        | Modal::Maintenance { .. } => {}
        Modal::Question(_)
        | Modal::Evolution { .. }
        | Modal::Onboarding { .. }
        | Modal::EffortPicker { .. }
        | Modal::ModePicker { .. }
        | Modal::ConfirmDeleteBot { .. }
        | Modal::ConfirmDeleteSession { .. }
        | Modal::MessageActions { .. }
        | Modal::Postfach { .. }
        | Modal::Jobs { .. }
        | Modal::Audit { .. }
        | Modal::Checkpoints { .. }
        | Modal::RewindConfirm { .. }
        | Modal::DiffView { .. }
        | Modal::Quota
        | Modal::Tasks { .. }
        | Modal::Help
        | Modal::Updates { .. }
        | Modal::Devices { .. }
        | Modal::Channels { .. }
        | Modal::Identities { .. }
        | Modal::RecipeGallery { .. }
        | Modal::ImageViewer(_)
        | Modal::WhatsNew { .. } => {}
        Modal::Hub { .. } => modals_hub::paste_into_hub(state, &single_line),
    }
}

/// Processes trackpad scroll and left-click events across the top-bar nav pills,
/// composer status strip pills, sidebar tree, full-canvas views, floating dialogs,
/// permission actions, and individual chat tool/thought/code cards.
pub async fn handle_mouse(
    mouse: MouseEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mouse.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            if state.skip_intro() {
                return;
            }
            let scroll_up = matches!(mouse.kind, MouseEventKind::ScrollUp);
            handle_mouse_wheel(mouse.column, mouse.row, scroll_up, state);
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if state.modal == Modal::None {
                state.drag_chat_selection(mouse.column, mouse.row);
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            let pending = state
                .chat_selection
                .as_ref()
                .filter(|s| s.dragging)
                .and_then(|s| s.pending_click.clone());
            if let Some(text) = state.finish_chat_selection() {
                copy_chat_selection(state, &text);
            } else if state.chat_selection.as_ref().is_some_and(|s| !s.active) {
                // A plain click: nothing selected.
                state.chat_selection = None;
                if let Some(ChatRowTarget::CodeBlock(idx)) = pending {
                    copy_code_block_by_idx(idx, state);
                }
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if state.skip_intro() {
                return;
            }
            // Any click drops the current chat selection; a press in the chat starts a new one.
            state.clear_chat_selection();
            // 0. Click outside a centered floating dialog (or `/btw` overlay) on the dimmed scrim to dismiss.
            if state.modal != Modal::None
                && !state.modal.is_full_canvas()
                && !matches!(state.modal, Modal::Onboarding { .. })
            {
                let modal_rect = state.last_floating_modal_rect.get();
                if modal_rect.width > 0
                    && modal_rect.height > 0
                    && !rect_contains(modal_rect, mouse.column, mouse.row)
                {
                    if matches!(state.modal, Modal::WhatsNew { .. }) {
                        modals_update::dismiss_whats_new(state, client_tx).await;
                    } else if matches!(state.modal, Modal::Question(_) | Modal::PlanReview(_)) {
                        state.dismiss_prompt_modal();
                    } else {
                        state.modal = Modal::None;
                    }
                    return;
                }
            }
            // 0a. Clickable action rows inside the floating Updates dialog.
            if matches!(state.modal, Modal::Updates { .. }) {
                let hit = state
                    .last_update_action_hits
                    .borrow()
                    .iter()
                    .find(|(r, _)| rect_contains(*r, mouse.column, mouse.row))
                    .map(|(_, a)| *a);
                if let Some(action) = hit {
                    if let Some(idx) = state.update_actions().iter().position(|a| *a == action)
                        && let Modal::Updates { selected, .. } = &mut state.modal
                    {
                        *selected = idx;
                    }
                    modals_update::run_update_action(action, state, client_tx).await;
                }
                return;
            }
            // 0a'. Clickable action and device rows inside the floating Devices dialog.
            if matches!(state.modal, Modal::Devices { .. }) {
                let action = state
                    .last_devices_action_hits
                    .borrow()
                    .iter()
                    .find(|(r, _)| rect_contains(*r, mouse.column, mouse.row))
                    .map(|(_, a)| *a);
                if let Some(action) = action {
                    modals_devices::run_devices_action(action, state, client_tx).await;
                    return;
                }
                let row = state
                    .last_devices_row_hits
                    .borrow()
                    .iter()
                    .find(|(r, _)| rect_contains(*r, mouse.column, mouse.row))
                    .map(|(_, idx)| *idx);
                if let Some(idx) = row
                    && let Modal::Devices { selected } = &mut state.modal
                {
                    *selected = idx;
                }
                return;
            }
            // 0a''. Clicking a search result opens it (rows start below the query and divider).
            if matches!(state.modal, Modal::Search { .. }) {
                let rect = state.last_floating_modal_rect.get();
                let first_row = rect.y.saturating_add(3);
                if rect_contains(rect, mouse.column, mouse.row) && mouse.row >= first_row {
                    let idx = usize::from(mouse.row - first_row);
                    if idx < state.search_hits.len().min(12) {
                        let hit = state.search_hits[idx].clone();
                        modals_core::open_search_hit(hit, state, client_tx).await;
                        return;
                    }
                }
            }
            // 0b. Clickable options / tabs / actions inside the question modal and plan card.
            if handle_prompt_modal_click(mouse.column, mouse.row, state, client_tx).await {
                return;
            }
            if state.modal == Modal::None && state.btw_overlay.is_some() {
                let btw_rect = state.last_floating_modal_rect.get();
                if btw_rect.width > 0
                    && btw_rect.height > 0
                    && !rect_contains(btw_rect, mouse.column, mouse.row)
                {
                    state.btw_overlay = None;
                    return;
                }
            }

            // 1. Clickable Workspace Dock / Header Quick-Nav pills (always active except during Onboarding).
            if !matches!(state.modal, Modal::Onboarding { .. }) {
                let hit_tab = state
                    .last_nav_pills
                    .borrow()
                    .iter()
                    .find(|p| p.contains(mouse.column, mouse.row))
                    .map(|p| p.tab);
                if let Some(tab) = hit_tab {
                    activate_top_nav_tab(tab, state, client_tx).await;
                    return;
                }

                // 1a. Clickable narrow `<88` header active-bot switcher pill (`@bot ▾`).
                if rect_contains(
                    state.last_header_bot_pill_rect.get(),
                    mouse.column,
                    mouse.row,
                ) {
                    state.open_bot_switcher();
                    state.trigger_modal_scrim();
                    return;
                }

                // 1a'. Clickable header update badge and version-mismatch notice strip.
                if state.modal == Modal::None || state.modal.is_full_canvas() {
                    if rect_contains(
                        state.last_version_notice_dismiss_rect.get(),
                        mouse.column,
                        mouse.row,
                    ) {
                        state.dismiss_version_notice();
                        return;
                    }
                    if rect_contains(state.last_header_update_rect.get(), mouse.column, mouse.row)
                        || rect_contains(
                            state.last_version_notice_rect.get(),
                            mouse.column,
                            mouse.row,
                        )
                    {
                        modals_update::open_updates(state, client_tx).await;
                        return;
                    }
                }

                // 1b. Clickable `[⌘K]` Command Palette trigger in the calm header.
                let pal_rect = state.last_header_palette_rect.get();
                if rect_contains(pal_rect, mouse.column, mouse.row) {
                    open_menu(state);
                    state.trigger_modal_scrim();
                    return;
                }

                // 1c. Clickable Sidebar quick-action buttons `[+ Bot]` / `[+ WT]`.
                if rect_contains(
                    state.last_sidebar_new_bot_rect.get(),
                    mouse.column,
                    mouse.row,
                ) {
                    state.open_create_bot_modal();
                    state.trigger_modal_scrim();
                    return;
                }
                if rect_contains(
                    state.last_sidebar_new_wt_rect.get(),
                    mouse.column,
                    mouse.row,
                ) {
                    open_create_thread_modal(state, true);
                    state.trigger_modal_scrim();
                    return;
                }

                // 1d. Clickable Sidebar Agent/Thread rows (works from Chat AND Full-Canvas Views, honoring scroll!).
                if state.modal == Modal::None || state.modal.is_full_canvas() {
                    let agents_rect = state.last_sidebar_agents_area.get();
                    if rect_contains(agents_rect, mouse.column, mouse.row) {
                        let row_idx = state
                            .last_sidebar_scroll
                            .get()
                            .saturating_add((mouse.row - agents_rect.y) as usize);
                        let entries = state.sidebar_entries();
                        if row_idx < entries.len() {
                            state.sidebar_cursor = row_idx;
                            let is_group = matches!(
                                entries.get(row_idx),
                                Some(
                                    SidebarEntry::KanbanGroup { .. }
                                        | SidebarEntry::ArchiveGroup { .. }
                                )
                            );
                            if !is_group && state.modal.is_full_canvas() {
                                state.modal = Modal::None;
                                state.trigger_view_sweep();
                            }
                            activate_sidebar_entry(state, client_tx, true).await;
                            return;
                        }
                    }
                }
            }

            // 1e. Clickable hit targets inside Full-Canvas Workspace Views (Kanban, DiffView, Playbooks, Rooms).
            if state.modal.is_full_canvas() {
                handle_full_canvas_click(mouse.column, mouse.row, state, client_tx).await;
                return;
            }

            if state.modal != Modal::None {
                return;
            }

            // 2. Clickable Chat floating `↓ N lines · End to jump` pill.
            if rect_contains(
                state.last_chat_jump_pill_rect.get(),
                mouse.column,
                mouse.row,
            ) {
                state.scroll_to_bottom();
                return;
            }

            // 2a. Clickable prompt bar actions (`[y] Allow once`, `[a] Always: …`, `[n] Reject`,
            // `[o] Answer` / `[o] Review plan`).
            if state.permission_reject.is_none() {
                let hit = state
                    .last_permission_action_hits
                    .borrow()
                    .iter()
                    .find(|(r, _)| rect_contains(*r, mouse.column, mouse.row))
                    .map(|(_, a)| *a);
                if let Some(action) = hit {
                    run_bar_action(action, state, client_tx).await;
                    return;
                }
                // A click elsewhere on the bar gives it keyboard focus.
                if rect_contains(state.last_prompt_bar_area.get(), mouse.column, mouse.row) {
                    state.focus_prompt();
                    return;
                }
            }

            // 2b. Clickable `[×]` remove buttons on queued attachment chips.
            let att_strip = state.last_attachment_strip_area.get();
            if att_strip.width > 0
                && att_strip.height > 0
                && mouse.row == att_strip.y
                && mouse.column >= att_strip.x
                && mouse.column < att_strip.x.saturating_add(att_strip.width)
            {
                let rel_x = mouse.column.saturating_sub(att_strip.x);
                let remove_idx = state
                    .last_attachment_remove_bounds
                    .borrow()
                    .iter()
                    .find(|(s, e, _)| rel_x >= *s && rel_x < *e)
                    .map(|(_, _, idx)| *idx);
                if let Some(idx) = remove_idx
                    && idx < state.pending_attachments.len()
                {
                    let removed = state.pending_attachments.remove(idx);
                    state.status_banner = Some(format!("Removed {}", removed.filename()));
                    return;
                }
            }

            // 2c. Clickable model / effort / mode / inbox-mode pills on the composer status strip.
            let strip = state.last_status_strip_area.get();
            if strip.width > 0
                && strip.height > 0
                && mouse.row == strip.y
                && mouse.column >= strip.x
                && mouse.column < strip.x.saturating_add(strip.width)
            {
                let rel_x = mouse.column.saturating_sub(strip.x);
                let [(m_s, m_e), (e_s, e_e), (p_s, p_e), (i_s, i_e)] =
                    state.last_status_pill_bounds.get();
                if rel_x >= m_s && rel_x < m_e {
                    state.open_model_picker();
                    state.trigger_modal_scrim();
                    return;
                } else if rel_x >= e_s && rel_x < e_e {
                    state.open_effort_picker();
                    state.trigger_modal_scrim();
                    return;
                } else if rel_x >= p_s && rel_x < p_e {
                    cycle_active_bot_mode(state, client_tx).await;
                    return;
                } else if rel_x >= i_s && rel_x < i_e {
                    toggle_inbox_mode(state);
                    return;
                }
                let (task_s, task_e) = state.last_status_tasks_bounds.get();
                if task_e > task_s && rel_x >= task_s && rel_x < task_e {
                    state.open_tasks_modal();
                    return;
                }
            }

            // 3. Individual clickable Tool Cards, Thought blocks, Code blocks, Deliverables, and Empty-Chat quick actions.
            let chat = state.last_chat_area.get();
            let inside_chat = chat.width > 0
                && chat.height > 0
                && mouse.column >= chat.x
                && mouse.column < chat.x.saturating_add(chat.width)
                && mouse.row >= chat.y
                && mouse.row < chat.y.saturating_add(chat.height);
            if inside_chat {
                let row_idx = (mouse.row - chat.y) as usize;
                let target = state
                    .last_chat_hit_rows
                    .borrow()
                    .get(row_idx)
                    .cloned()
                    .flatten();
                let clicks = register_chat_click(state, mouse.column, mouse.row);
                let pos = state.chat_pos_at(mouse.column, mouse.row);
                let selectable = matches!(target, None | Some(ChatRowTarget::CodeBlock(_)));
                if selectable && let Some(pos) = pos {
                    match (clicks, target) {
                        // A press on a code block copies the whole block on release unless
                        // it turns into a drag.
                        (1, pending) => state.begin_chat_selection(pos, pending),
                        (2, _) => {
                            if let Some(text) = state.select_chat_word(pos) {
                                copy_chat_selection(state, &text);
                            }
                        }
                        _ => {
                            if let Some(text) = state.select_chat_line(pos) {
                                copy_chat_selection(state, &text);
                            }
                        }
                    }
                } else if let Some(hit) = target {
                    match hit {
                        ChatRowTarget::ToolCard(tool_use_id) => {
                            state.selected_tool_id = Some(tool_use_id.clone());
                            let expanded = state.toggle_tool_card(&tool_use_id);
                            state.status_banner = Some(if expanded {
                                "Tool card expanded".to_owned()
                            } else {
                                "Tool card collapsed".to_owned()
                            });
                        }
                        ChatRowTarget::ToolOutput(tool_use_id) => {
                            if state.open_tool_output(Some(&tool_use_id)) {
                                state.trigger_modal_scrim();
                            }
                        }
                        ChatRowTarget::ThoughtOutput(seq) => {
                            if let Some(pager) = state.thought_pager(seq) {
                                state.modal = Modal::OutputPager(Box::new(pager));
                                state.trigger_modal_scrim();
                            }
                        }
                        ChatRowTarget::ThoughtBlock(seq) => {
                            let expanded = state.toggle_thought_block(seq);
                            state.status_banner = Some(if expanded {
                                "Thought expanded".to_owned()
                            } else {
                                "Thought collapsed".to_owned()
                            });
                        }
                        ChatRowTarget::EmptyAction(action) => {
                            activate_empty_action(action, state, client_tx).await;
                        }
                        ChatRowTarget::Deliverable(path) => {
                            open_deliverable_path(&path, state);
                        }
                        ChatRowTarget::CodeBlock(idx) => {
                            copy_code_block_by_idx(idx, state);
                        }
                        ChatRowTarget::ImageThumb { key, .. } | ChatRowTarget::Image(key) => {
                            if modals_image::open_image_viewer(state, Some(&key)) {
                                state.trigger_modal_scrim();
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// Counts presses on the same chat cell in quick succession: 1, 2 (word), 3 (line).
fn register_chat_click(state: &mut AppState, col: u16, row: u16) -> u8 {
    let now = std::time::Instant::now();
    let count = match state.chat_last_click {
        Some(last)
            if last.col == col
                && last.row == row
                && now.saturating_duration_since(last.at) < crate::app::selection::MULTI_CLICK =>
        {
            last.count % 3 + 1
        }
        _ => 1,
    };
    state.chat_last_click = Some(crate::app::selection::ChatClick {
        at: now,
        col,
        row,
        count,
    });
    count
}

/// Routes mouse wheel scroll events to the hovered Sidebar or active view/modal instead
/// of blindly scrolling hidden Chat.
fn handle_mouse_wheel(col: u16, row: u16, scroll_up: bool, state: &mut AppState) {
    // 1. Scroll Sidebar agents list when hovered over sidebar.
    if (state.modal == Modal::None || state.modal.is_full_canvas())
        && rect_contains(state.last_sidebar_area.get(), col, row)
    {
        let entries_len = state.sidebar_entries().len();
        if entries_len > 0 {
            if scroll_up {
                state.sidebar_cursor = state.sidebar_cursor.saturating_sub(1);
                let prev = state.last_sidebar_scroll.get();
                if state.sidebar_cursor < prev {
                    state.last_sidebar_scroll.set(state.sidebar_cursor);
                }
            } else {
                state.sidebar_cursor = (state.sidebar_cursor + 1).min(entries_len - 1);
            }
        }
        return;
    }

    if matches!(state.modal, Modal::Updates { .. } | Modal::WhatsNew { .. }) {
        modals_update::scroll_update_notes(state, scroll_up);
        return;
    }
    if matches!(state.modal, Modal::PlanReview(_)) {
        modals_prompts::scroll_plan_wheel(state, scroll_up);
        return;
    }
    if let Modal::OutputPager(pager) = &mut state.modal {
        pager.scroll_by(if scroll_up { -3 } else { 3 });
        return;
    }
    if matches!(state.modal, Modal::ImageViewer(_)) {
        modals_image::scroll_image_viewer(state, scroll_up);
        return;
    }

    // 2. Route to the active view/modal.
    match &state.modal {
        Modal::None => {
            if scroll_up {
                state.scroll_up(3);
            } else {
                state.scroll_down(3);
            }
        }
        Modal::DiffView {
            diff,
            selected_file,
            ..
        } => {
            let active_patch = state
                .diff_files
                .get(*selected_file)
                .map_or(diff.as_str(), |f| f.patch.as_str());
            let max_s = active_patch
                .lines()
                .count()
                .saturating_sub(1)
                .min(u16::MAX as usize) as u16;
            if let Modal::DiffView { scroll, .. } = &mut state.modal {
                *scroll = if scroll_up {
                    scroll.saturating_sub(3)
                } else {
                    scroll.saturating_add(3).min(max_s)
                };
            }
        }
        Modal::Playbooks {
            tab,
            mode: PlaybookModalMode::Browse,
            ..
        } => {
            let row_count = match tab {
                PlaybookModalTab::Guides => state.playbook_guides.len(),
                PlaybookModalTab::Observations => state.playbook_observations.len(),
                PlaybookModalTab::Search if state.playbook_consult.is_none() => {
                    state.playbook_search_hits.len()
                }
                _ => 0,
            };
            if let Modal::Playbooks {
                selected_row,
                scroll,
                ..
            } = &mut state.modal
            {
                if row_count > 0 {
                    *selected_row = if scroll_up {
                        selected_row.saturating_sub(1)
                    } else {
                        (*selected_row + 1).min(row_count - 1)
                    };
                } else {
                    *scroll = if scroll_up {
                        scroll.saturating_sub(3)
                    } else {
                        scroll.saturating_add(3)
                    };
                }
            }
        }
        Modal::Playbooks {
            mode: PlaybookModalMode::Reader { .. },
            ..
        } => {
            if let Modal::Playbooks {
                mode: PlaybookModalMode::Reader { scroll, .. },
                ..
            } = &mut state.modal
            {
                *scroll = if scroll_up {
                    scroll.saturating_sub(3)
                } else {
                    scroll.saturating_add(3)
                };
            }
        }
        Modal::Evolution {
            tab,
            creating: false,
            ..
        } => {
            let row_count = match tab {
                EvolutionTab::Skills => state.evolution_candidates.len(),
                EvolutionTab::Archive => state.evolution_archive_rows().len(),
                EvolutionTab::Friction => state.evolution_episodes.len(),
            };
            if let Modal::Evolution { selected, .. } = &mut state.modal
                && row_count > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(row_count - 1)
                };
            }
        }
        Modal::Kanban {
            status_filter,
            selected,
            mode: KanbanModalMode::Browse,
        } => {
            let next = kanban_move_vertical(
                state,
                *status_filter,
                *selected,
                if scroll_up { -1 } else { 1 },
            );
            if let Modal::Kanban { selected, .. } = &mut state.modal {
                *selected = next;
            }
        }
        Modal::Kanban {
            mode: KanbanModalMode::EpicReport { .. },
            ..
        } => {
            if let Modal::Kanban {
                mode: KanbanModalMode::EpicReport { scroll, .. },
                ..
            } = &mut state.modal
            {
                *scroll = if scroll_up {
                    scroll.saturating_sub(3)
                } else {
                    scroll.saturating_add(3)
                };
            }
        }
        Modal::Kanban {
            mode: KanbanModalMode::Detail { .. },
            ..
        } => {
            if let Modal::Kanban {
                mode: KanbanModalMode::Detail { scroll, .. },
                ..
            } = &mut state.modal
            {
                *scroll = if scroll_up {
                    scroll.saturating_sub(3)
                } else {
                    scroll.saturating_add(3)
                };
            }
        }
        Modal::Memory {
            query,
            include_invalidated,
            mode,
            ..
        } => match mode {
            MemoryModalMode::History { .. } => {
                if let Modal::Memory {
                    mode: MemoryModalMode::History { scroll, .. },
                    ..
                } = &mut state.modal
                {
                    *scroll = if scroll_up {
                        scroll.saturating_sub(3)
                    } else {
                        scroll.saturating_add(3)
                    };
                }
            }
            MemoryModalMode::Browse | MemoryModalMode::Filter => {
                let len = state
                    .visible_memory_facts(query, *include_invalidated)
                    .len();
                if let Modal::Memory { selected, .. } = &mut state.modal
                    && len > 0
                {
                    *selected = if scroll_up {
                        selected.saturating_sub(1)
                    } else {
                        (*selected + 1).min(len - 1)
                    };
                }
            }
            MemoryModalMode::Review { .. } => {
                let len = state.memory_review.as_ref().map_or(0, |r| r.items.len());
                if let Modal::Memory {
                    mode: MemoryModalMode::Review { selected },
                    ..
                } = &mut state.modal
                    && len > 0
                {
                    *selected = if scroll_up {
                        selected.saturating_sub(1)
                    } else {
                        (*selected + 1).min(len - 1)
                    };
                }
            }
            MemoryModalMode::Remember { .. } | MemoryModalMode::ConfirmForget { .. } => {}
        },
        Modal::Rooms {
            mode: RoomsModalMode::Chat,
            ..
        } => {
            if rect_contains(state.last_rooms_rail_area.get(), col, row) {
                let len = state.rooms.len();
                if let Modal::Rooms { selected, .. } = &mut state.modal
                    && len > 0
                {
                    *selected = if scroll_up {
                        selected.saturating_sub(1)
                    } else {
                        (*selected + 1).min(len - 1)
                    };
                    state.room_scroll = 0;
                }
            } else {
                state.room_scroll = if scroll_up {
                    state.room_scroll.saturating_add(3)
                } else {
                    state.room_scroll.saturating_sub(3)
                };
            }
        }
        Modal::Audit { .. } => {
            let len = state.audit_entries.len();
            if let Modal::Audit { selected } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(3)
                } else {
                    (*selected + 3).min(len - 1)
                };
            }
        }
        Modal::NeedsYou { .. } => {
            let len = state.needs_you.items.len();
            if let Modal::NeedsYou {
                selected,
                input: None,
            } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Mission { .. } => {
            let len = state.mission_rows().len();
            if let Modal::Mission {
                selected,
                confirm_stop,
            } = &mut state.modal
                && len > 0
            {
                *confirm_stop = None;
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Postfach { .. } => {
            let len = state.inbox_entries().len();
            if let Modal::Postfach { selected } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Jobs {
            mode: crate::app::JobsModalMode::Browse,
            ..
        } => {
            let len = state.active_bot_jobs().len();
            if let Modal::Jobs { selected, .. } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Knowledge {
            query,
            mode: KnowledgeModalMode::Browse | KnowledgeModalMode::Filter,
            ..
        } => {
            if rect_contains(state.last_knowledge_preview_area.get(), col, row) {
                if let Modal::Knowledge { scroll, .. } = &mut state.modal {
                    *scroll = if scroll_up {
                        scroll.saturating_sub(3)
                    } else {
                        scroll.saturating_add(3)
                    };
                }
            } else {
                let len = state.filtered_knowledge_docs(query).len();
                if let Modal::Knowledge {
                    selected, scroll, ..
                } = &mut state.modal
                    && len > 0
                {
                    *selected = if scroll_up {
                        selected.saturating_sub(1)
                    } else {
                        (*selected + 1).min(len - 1)
                    };
                    *scroll = 0;
                }
            }
        }
        Modal::Hooks {
            mode: HooksModalMode::Browse,
            ..
        } => {
            let len = state.hooks.len();
            if let Modal::Hooks { selected, .. } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Library {
            mode: LibraryModalMode::Browse,
            ..
        } => {
            let len = state.library_items.len();
            if let Modal::Library { selected, .. } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Hosts {
            mode: HostsModalMode::Browse,
            ..
        } => {
            let len = state.host_browse_rows().len();
            if let Modal::Hosts { selected, .. } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Search { .. } => {
            let len = state.search_hits.len();
            if let Modal::Search { selected, .. } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::CommandPalette { query, .. } => {
            let len = fuzzy_filter_commands(query).len();
            if let Modal::CommandPalette { selected, .. } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::BotSwitcher { query, .. } => {
            let len = state.filtered_bot_switcher_items(query).len();
            if let Modal::BotSwitcher { selected, .. } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Tasks { .. } => {
            let len = state.tasks_modal_row_count();
            if let Modal::Tasks { selected } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        Modal::Checkpoints { .. } => {
            let len = state.active_session_checkpoints().len();
            if let Modal::Checkpoints { selected } = &mut state.modal
                && len > 0
            {
                *selected = if scroll_up {
                    selected.saturating_sub(1)
                } else {
                    (*selected + 1).min(len - 1)
                };
            }
        }
        _ => {}
    }
}

/// Handles left-clicks inside Full-Canvas Workspace Views (Kanban, DiffView, Playbooks, Rooms).
async fn handle_full_canvas_click(
    col: u16,
    row: u16,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match state.modal.clone() {
        Modal::Kanban {
            status_filter,
            selected,
            mode: KanbanModalMode::Browse,
        } => {
            let filter_hit = state
                .last_kanban_filter_hits
                .borrow()
                .iter()
                .find(|(r, _)| rect_contains(*r, col, row))
                .map(|(_, st)| *st);
            if let Some(target_filter) = filter_hit {
                state.modal = Modal::Kanban {
                    status_filter: target_filter,
                    selected: 0,
                    mode: KanbanModalMode::Browse,
                };
                return;
            }
            let card_hit = state
                .last_kanban_card_hits
                .borrow()
                .iter()
                .find(|(r, _)| rect_contains(*r, col, row))
                .map(|(_, tid)| *tid);
            if let Some(task_id) = card_hit {
                let visible = state.visible_kanban_tasks(status_filter);
                if let Some(pos) = visible.iter().position(|t| t.id == task_id) {
                    if pos == selected {
                        if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::GetKanbanTask { task_id }).await;
                        }
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected: pos,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input: String::new(),
                                input_mode: KanbanDetailInputMode::None,
                                scroll: 0,
                            },
                        };
                    } else {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected: pos,
                            mode: KanbanModalMode::Browse,
                        };
                    }
                }
            }
        }
        Modal::DiffView {
            typing_comment: false,
            ..
        } => {
            let file_hit = state
                .last_diff_file_hits
                .borrow()
                .iter()
                .find(|(r, _)| rect_contains(*r, col, row))
                .map(|(_, idx)| *idx);
            if let Some(idx) = file_hit
                && idx < state.diff_files.len()
                && let Modal::DiffView {
                    selected_file,
                    scroll,
                    ..
                } = &mut state.modal
            {
                *selected_file = idx;
                *scroll = 0;
            }
        }
        Modal::Playbooks {
            tab,
            mode: PlaybookModalMode::Browse,
            ..
        } => {
            let rail_hit = state
                .last_playbook_rail_hits
                .borrow()
                .iter()
                .find(|(r, _)| rect_contains(*r, col, row))
                .map(|(_, slug)| slug.clone());
            if let Some(slug) = rail_hit {
                state.active_playbook = Some(slug.clone());
                state.playbook_doc = None;
                state.playbook_consult = None;
                state.playbook_search_hits.clear();
                if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::GetPlaybook { name: slug }).await;
                }
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row: 0,
                    scroll: 0,
                    mode: PlaybookModalMode::Browse,
                };
                return;
            }
            let tab_hit = state
                .last_playbook_tab_hits
                .borrow()
                .iter()
                .find(|(r, _)| rect_contains(*r, col, row))
                .map(|(_, tb)| *tb);
            if let Some(next_tab) = tab_hit {
                state.modal = Modal::Playbooks {
                    tab: next_tab,
                    selected_row: 0,
                    scroll: 0,
                    mode: PlaybookModalMode::Browse,
                };
            }
        }
        Modal::Evolution {
            creating: false, ..
        } => {
            let tab_hit = state
                .last_evolution_tab_hits
                .borrow()
                .iter()
                .find(|(r, _)| rect_contains(*r, col, row))
                .map(|(_, tb)| *tb);
            if let Some(next_tab) = tab_hit {
                if let Modal::Evolution { tab, selected, .. } = &mut state.modal {
                    *tab = next_tab;
                    *selected = 0;
                }
                return;
            }
            let row_hit = state
                .last_evolution_row_hits
                .borrow()
                .iter()
                .find(|(r, _)| rect_contains(*r, col, row))
                .map(|(_, idx)| *idx);
            if let Some(idx) = row_hit
                && let Modal::Evolution { selected, .. } = &mut state.modal
            {
                *selected = idx;
            }
        }
        Modal::Rooms {
            input,
            mode: RoomsModalMode::Chat,
            ..
        } => {
            let rail_hit = state
                .last_rooms_rail_hits
                .borrow()
                .iter()
                .find(|(r, _)| rect_contains(*r, col, row))
                .map(|(_, idx)| *idx);
            if let Some(idx) = rail_hit
                && let Some(room) = state.rooms.get(idx).cloned()
            {
                state.room_scroll = 0;
                state.modal = Modal::Rooms {
                    selected: idx,
                    input,
                    mode: RoomsModalMode::Chat,
                };
                if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::ListRoomMessages { room_id: room.id })
                        .await;
                }
            }
        }
        _ => {}
    }
}

fn rect_contains(r: ratatui::layout::Rect, col: u16, row: u16) -> bool {
    r.width > 0
        && r.height > 0
        && col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

/// `Cmd+K` is the terminal's own clear-screen binding on macOS and normally never reaches
/// the app. When a terminal does forward it (kitty keyboard protocol with the binding
/// removed, reported as `Super+K`), treat it like `Ctrl+K`: open the menu and repaint.
fn super_k_as_ctrl_k(key: KeyEvent) -> KeyEvent {
    let is_super_k = key.modifiers.contains(KeyModifiers::SUPER)
        && !key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('k') | KeyCode::Char('K'));
    if !is_super_k {
        return key;
    }
    let mut mapped = key;
    mapped.code = KeyCode::Char('k');
    mapped.modifiers = KeyModifiers::CONTROL;
    mapped
}

/// Returns `true` when the user requested quit.
pub async fn handle_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) -> bool {
    state.normalize_focus();
    let key = super_k_as_ctrl_k(key);
    // `Ctrl+L` (the usual TUI redraw key; in the chat view it still opens the model picker)
    // and `Ctrl+K` repaint every cell: a terminal can wipe its screen without telling the
    // app (e.g. `Cmd+K`), and the diffing renderer would leave the UI blank.
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('l') | KeyCode::Char('k'))
    {
        state.request_full_redraw();
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('c') => {
                return handle_ctrl_c(state, client_tx, std::time::Instant::now()).await;
            }
            // Ctrl+D on an empty composer exits (shell convention); with text it deletes
            // the character under the cursor.
            KeyCode::Char('d')
                if state.modal == Modal::None
                    && state.permission_reject.is_none()
                    && state.composer.is_empty() =>
            {
                return true;
            }
            _ => {}
        }
    }

    // Any keypress during the startup intro skips smoothly straight into the workspace.
    if state.skip_intro() {
        return false;
    }

    // Esc drops a chat selection first (before it would interrupt a running turn).
    if key.code == KeyCode::Esc && state.modal == Modal::None && state.clear_chat_selection() {
        state.status_banner = Some("Selection cleared".to_owned());
        return false;
    }

    let was_modal = state.modal != Modal::None;
    let was_full = state.modal.is_full_canvas();

    // Global shortcuts remain active inside all Full-Canvas Views whenever not typing
    // inside a text-input sub-mode.
    if was_full && !state.modal.is_text_input_submode() {
        if key.code == KeyCode::F(1) {
            state.modal = Modal::Help;
            state.trigger_modal_scrim();
            return false;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('k') => {
                    open_menu(state);
                    state.trigger_modal_scrim();
                    return false;
                }
                KeyCode::Char('p') => {
                    open_postfach(state, client_tx).await;
                    state.trigger_view_sweep();
                    return false;
                }
                KeyCode::Char('r') => {
                    modals_cockpit::open_needs_you(state, client_tx).await;
                    state.trigger_view_sweep();
                    return false;
                }
                KeyCode::Char('x') => {
                    modals_cockpit::open_mission(state, client_tx).await;
                    state.trigger_view_sweep();
                    return false;
                }
                KeyCode::Char('\\') => {
                    toggle_sidebar(state);
                    return false;
                }
                KeyCode::Char('m') => {
                    toggle_mouse_capture(state);
                    return false;
                }
                KeyCode::Char('t') => {
                    state.open_bot_switcher();
                    state.trigger_modal_scrim();
                    return false;
                }
                _ => {}
            }
        }
    }

    if state.modal != Modal::None {
        let quit = handle_modal_key(key, state, client_tx).await;
        if was_full && state.modal == Modal::None {
            state.trigger_view_sweep();
        } else if !was_modal && state.modal != Modal::None && !state.modal.is_full_canvas() {
            state.trigger_modal_scrim();
        }
        return quit;
    }

    if key.code == KeyCode::F(1) {
        state.modal = Modal::Help;
        state.trigger_modal_scrim();
        return false;
    }

    // Global macOS-native Ctrl shortcuts.
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('k') => {
                open_menu(state);
                state.trigger_modal_scrim();
                return false;
            }
            KeyCode::Char('t') => {
                state.open_bot_switcher();
                state.trigger_modal_scrim();
                return false;
            }
            KeyCode::Char('p') => {
                open_postfach(state, client_tx).await;
                return false;
            }
            KeyCode::Char('r') => {
                modals_cockpit::open_needs_you(state, client_tx).await;
                state.trigger_view_sweep();
                return false;
            }
            KeyCode::Char('x') => {
                modals_cockpit::open_mission(state, client_tx).await;
                state.trigger_view_sweep();
                return false;
            }
            KeyCode::Char('o') => {
                state.toggle_all_tools();
                return false;
            }
            KeyCode::Char('e') => {
                state.toggle_all_thinking();
                return false;
            }
            KeyCode::Char('y') => {
                copy_last_reply(state);
                return false;
            }
            KeyCode::Char('v') if state.permission_reject.is_none() => {
                state.last_key_at = Some(std::time::Instant::now());
                paste_from_clipboard(state);
                return false;
            }
            KeyCode::Char('m') => {
                toggle_mouse_capture(state);
                return false;
            }
            KeyCode::Char('\\') => {
                toggle_sidebar(state);
                return false;
            }
            KeyCode::Char('n') => {
                state.open_create_bot_modal();
                return false;
            }
            KeyCode::Char('b') => {
                open_create_thread_modal(state, false);
                return false;
            }
            KeyCode::Char('l') => {
                state.open_model_picker();
                return false;
            }
            KeyCode::Char('g') => {
                state.open_effort_picker();
                return false;
            }
            KeyCode::Char('f') => {
                open_search_modal(state);
                return false;
            }
            _ => {}
        }
    }

    // Inline 1-line Reject-with-Reason prompt intercepts typing until Enter or Esc.
    if state.permission_reject.is_some() {
        match key.code {
            KeyCode::Esc => {
                state.permission_reject = None;
                state.status_banner = Some("Reject cancelled".to_owned());
            }
            KeyCode::Enter => {
                if let Some(draft) = state.permission_reject.take() {
                    let trimmed = draft.reason.trim();
                    let reason = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                    send_permission_decision(
                        state,
                        draft.session_id,
                        draft.request_id,
                        PermissionBehavior::Reject { reason },
                        client_tx,
                    )
                    .await;
                }
            }
            KeyCode::Backspace => {
                if let Some(draft) = &mut state.permission_reject {
                    draft.reason.pop();
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(draft) = &mut state.permission_reject {
                    draft.reason.push(c);
                }
            }
            _ => {}
        }
        return false;
    }

    // Single-key prompt responses (`y` / `a` / `n` / `o`, ←/→ + Enter) act only while the
    // prompt bar itself has keyboard focus (Tab or ↓ from the chat reaches it). Typing in
    // the composer ("yes, but…") can never answer a prompt by accident.
    if state.focus == Focus::Prompt && !matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
        handle_prompt_bar_key(key, state, client_tx).await;
        return false;
    }

    // Dismiss `/btw` side-answer overlay cleanly on Esc without interrupting the stream.
    if state.btw_overlay.is_some() && key.code == KeyCode::Esc {
        state.btw_overlay = None;
        return false;
    }

    // Live floating Slash-Command Autocomplete Popup intercepts ↑/↓/Tab/Enter/Esc before pane cycling.
    if state.slash_popup_active() && handle_slash_popup_key(key, state, client_tx).await {
        return false;
    }

    // Live inline `@`-ContextRef Autocomplete Popup intercepts ↑/↓/Tab/Enter/Esc before pane cycling.
    if state.context_ref_popup_active() && handle_context_ref_popup_key(key, state, client_tx).await
    {
        return false;
    }

    let sidebar_shown = state.sidebar_visible && state.last_sidebar_area.get().width > 0;
    match key.code {
        KeyCode::Tab => {
            // Composer → prompt bar (when a prompt is pending) → sidebar / chat.
            if state.focus == Focus::Composer && state.focus_prompt() {
                return false;
            }
            state.focus = match state.focus {
                Focus::Sidebar => Focus::Chat,
                Focus::Chat => Focus::Composer,
                Focus::Composer | Focus::Prompt => {
                    if sidebar_shown {
                        sync_sidebar_cursor_to_active(state);
                        Focus::Sidebar
                    } else {
                        Focus::Chat
                    }
                }
            };
        }
        KeyCode::BackTab => {
            if state.focus == Focus::Composer {
                cycle_active_bot_mode(state, client_tx).await;
            } else {
                state.focus = match state.focus {
                    Focus::Sidebar => Focus::Composer,
                    Focus::Chat => {
                        if sidebar_shown {
                            sync_sidebar_cursor_to_active(state);
                            Focus::Sidebar
                        } else {
                            Focus::Composer
                        }
                    }
                    Focus::Composer => Focus::Chat,
                    Focus::Prompt => Focus::Composer,
                };
            }
        }
        KeyCode::Esc => {
            let active_streaming = state
                .active_session_id()
                .is_some_and(|sid| state.stream_buffer.get(&sid).is_some_and(|s| !s.is_empty()));
            if !state.pending_attachments.is_empty()
                && !active_streaming
                && state.active_remote.is_none()
            {
                state.pending_attachments.clear();
                state.status_banner = Some("Attachments cleared".to_owned());
            } else {
                request_interrupt(state, client_tx).await;
            }
        }
        _ => match state.focus {
            Focus::Sidebar => handle_sidebar_key(key, state, client_tx).await,
            Focus::Chat => {
                if !handle_chat_message_key(key, state, client_tx).await {
                    handle_chat_key(key, state);
                }
            }
            Focus::Composer | Focus::Prompt => {
                handle_composer_key(key, state, client_tx).await;
            }
        },
    }

    false
}

/// Sends an interrupt for the active (local or remote) session's running turn and
/// returns the status line describing it (`None` when there is no session to interrupt).
async fn request_interrupt(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) -> Option<&'static str> {
    let label = if let Some((host_name, _, sid)) = state.active_remote.clone() {
        if let Some(tx) = client_tx {
            let _ = tx
                .send(ClientFrame::RemoteInterrupt {
                    host_name,
                    session_id: sid,
                })
                .await;
        }
        "Remote interrupt requested"
    } else if let Some(sid) = state.selected_session_id
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::Interrupt { session_id: sid }).await;
        "Interrupt requested"
    } else if state.demo_mode && state.selected_session_id.is_some() {
        "Interrupt requested"
    } else {
        return None;
    };
    state.status_banner = Some(label.to_owned());
    Some(label)
}

/// Ctrl+C, Claude Code style. In order: a second Ctrl+C inside the confirm window exits;
/// otherwise cancel an inline reject reason, clear a non-empty composer (the text stays
/// in ↑ history), or interrupt the running turn; with nothing to do, arm the exit and show
/// "Press Ctrl+C again to exit". Returns `true` to quit.
pub(crate) async fn handle_ctrl_c(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
    now: std::time::Instant,
) -> bool {
    if state.exit_armed(now) {
        return true;
    }
    if state.modal == Modal::None {
        if state.permission_reject.take().is_some() {
            state.status_banner = Some("Reject cancelled".to_owned());
            return false;
        }
        if !state.composer.is_empty() {
            let draft = state.composer.trim().to_owned();
            if !draft.is_empty() {
                state.composer_push_history(&draft);
            }
            state.composer_clear();
            state.status_banner = Some("Composer cleared · ↑ restores it".to_owned());
            return false;
        }
        if state.active_turn_running() && request_interrupt(state, client_tx).await.is_some() {
            state.arm_exit(now);
            return false;
        }
    }
    state.arm_exit(now);
    false
}

/// Handles navigation and acceptance inside the floating `/` Slash-Command Popup.
/// Returns `true` when the key event was consumed by the popup.
async fn handle_slash_popup_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) -> bool {
    let matches = state.slash_popup_matches();
    if matches.is_empty() {
        return false;
    }
    let idx = state.slash_selected.min(matches.len() - 1);
    let selected = matches[idx].clone();

    match key.code {
        KeyCode::Up => {
            state.slash_selected = idx.saturating_sub(1);
            true
        }
        KeyCode::Down => {
            if idx + 1 < matches.len() {
                state.slash_selected = idx + 1;
            }
            true
        }
        KeyCode::Esc => {
            state.slash_popup_dismissed = true;
            true
        }
        KeyCode::Tab => {
            if selected.takes_arg {
                state.composer_set(&format!("{} ", selected.name));
            } else {
                state.composer_set(&selected.name);
                state.slash_popup_dismissed = true;
            }
            true
        }
        KeyCode::Enter if !is_newline_enter(&key) => {
            if selected.takes_arg {
                state.composer_set(&format!("{} ", selected.name));
            } else {
                let cmd_str = selected.name.clone();
                state.composer_clear();
                if let Some(cmd) = parse_slash_command(&cmd_str) {
                    execute_slash_command(cmd, state, client_tx).await;
                } else if selected.from_engine {
                    send_engine_slash_command(cmd_str, state, client_tx).await;
                }
            }
            true
        }
        _ => false,
    }
}

/// Handles navigation and acceptance inside the inline `@`-ContextRef Autocomplete Popup.
async fn handle_context_ref_popup_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) -> bool {
    let matches = state.context_ref_popup_matches();
    if matches.is_empty() {
        return false;
    }
    let idx = state.context_ref_selected.min(matches.len() - 1);
    let selected = matches[idx].clone();

    match key.code {
        KeyCode::Up => {
            state.context_ref_selected = idx.saturating_sub(1);
            true
        }
        KeyCode::Down => {
            if idx + 1 < matches.len() {
                state.context_ref_selected = idx + 1;
            }
            true
        }
        KeyCode::Esc => {
            state.context_ref_dismissed = true;
            true
        }
        KeyCode::Tab | KeyCode::Enter if !is_newline_enter(&key) => {
            if let Some((start, end, _)) =
                extract_at_ref_token(&state.composer, state.composer_cursor)
            {
                let needs_more = selected.token.ends_with(':');
                let replacement = if needs_more {
                    selected.token.clone()
                } else {
                    format!("{} ", selected.token)
                };
                state.composer_replace_char_range(start, end, &replacement);
                if needs_more {
                    request_context_ref_completions(state, client_tx).await;
                } else {
                    state.context_ref_dismissed = true;
                }
            }
            true
        }
        _ => false,
    }
}

async fn request_context_ref_completions(
    state: &AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some((_, _, token)) = extract_at_ref_token(&state.composer, state.composer_cursor) else {
        return;
    };
    if let (Some(session_id), Some(tx)) = (state.active_session_id(), client_tx) {
        let _ = tx
            .send(ClientFrame::CompleteContextRef {
                session_id,
                prefix: token,
            })
            .await;
    }
}

fn sync_sidebar_cursor_to_active(state: &mut AppState) {
    let entries = state.sidebar_entries();
    if let Some(pos) = entries.iter().position(|e| match e {
        SidebarEntry::SessionRow { session_id, .. } => {
            state.selected_session_id == Some(*session_id)
        }
        SidebarEntry::BotHeader { bot_idx, .. } => {
            state.selected_session_id.is_none() && *bot_idx == state.selected_bot_idx
        }
        SidebarEntry::KanbanGroup { .. } | SidebarEntry::ArchiveGroup { .. } => false,
    }) {
        state.sidebar_cursor = pos;
    }
}

async fn handle_sidebar_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let entries = state.sidebar_entries();
    if entries.is_empty() {
        return;
    }
    if state.sidebar_cursor >= entries.len() {
        state.sidebar_cursor = entries.len().saturating_sub(1);
    }

    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            state.sidebar_cursor = state.sidebar_cursor.saturating_sub(1);
            activate_sidebar_entry(state, client_tx, false).await;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if state.sidebar_cursor + 1 < entries.len() {
                state.sidebar_cursor += 1;
                activate_sidebar_entry(state, client_tx, false).await;
            }
        }
        KeyCode::Enter => {
            let toggled_group = activate_sidebar_entry(state, client_tx, true).await;
            if !toggled_group {
                state.focus = Focus::Composer;
            }
        }
        KeyCode::Char(' ') => {
            activate_sidebar_entry(state, client_tx, true).await;
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if let Some(entry) = entries.get(state.sidebar_cursor) {
                match *entry {
                    SidebarEntry::KanbanGroup { bot_id, .. } => {
                        state.expanded_kanban_groups.insert(bot_id);
                    }
                    SidebarEntry::ArchiveGroup { bot_id, .. } => {
                        state.expanded_archive_groups.insert(bot_id);
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Left | KeyCode::Char('h') => {
            if let Some(entry) = entries.get(state.sidebar_cursor) {
                match *entry {
                    SidebarEntry::KanbanGroup { bot_id, .. } => {
                        state.expanded_kanban_groups.remove(&bot_id);
                    }
                    SidebarEntry::ArchiveGroup { bot_id, .. } => {
                        state.expanded_archive_groups.remove(&bot_id);
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Char('p') => {
            if let Some(SidebarEntry::SessionRow { session_id, .. }) =
                entries.get(state.sidebar_cursor)
            {
                toggle_pin_session(*session_id, state, client_tx).await;
            }
        }
        KeyCode::Char('a') => {
            if let Some(SidebarEntry::SessionRow { session_id, .. }) =
                entries.get(state.sidebar_cursor)
            {
                toggle_archive_session(*session_id, state, client_tx).await;
            }
        }
        KeyCode::Char('r') => {
            if let Some(SidebarEntry::SessionRow { session_id, .. }) =
                entries.get(state.sidebar_cursor)
            {
                open_rename_session_modal(*session_id, state);
            }
        }
        KeyCode::Char('x') => {
            if let Some(SidebarEntry::SessionRow { session_id, .. }) =
                entries.get(state.sidebar_cursor)
            {
                open_delete_session_modal(*session_id, state);
            }
        }
        KeyCode::Char('d') | KeyCode::Delete => {
            if let Some(entry) = entries.get(state.sidebar_cursor) {
                match *entry {
                    SidebarEntry::SessionRow { session_id, .. } => {
                        open_delete_session_modal(session_id, state);
                    }
                    SidebarEntry::BotHeader { bot_idx, .. } => {
                        if let Some(bot) = state.bots.get(bot_idx) {
                            state.modal = Modal::ConfirmDeleteBot {
                                bot_id: bot.id,
                                bot_name: bot.name.clone(),
                            };
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn handle_chat_key(key: KeyEvent, state: &mut AppState) {
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            state.scroll_up(3);
        }
        // ↓ past the bottom of the transcript moves focus onto a pending prompt bar,
        // which sits right below the chat.
        KeyCode::Down if state.scroll_offset == 0 && state.focus_prompt() => {}
        KeyCode::Down | KeyCode::Char('j') => {
            state.scroll_down(3);
        }
        KeyCode::PageUp => {
            state.scroll_up(15);
        }
        KeyCode::PageDown => {
            state.scroll_down(15);
        }
        KeyCode::End | KeyCode::Char('G') => {
            state.scroll_to_bottom();
        }
        // `[` / `]` select the previous / next tool card, `o` / Enter open the selected
        // (or latest) one in the full-output pager.
        KeyCode::Char('[') => state.step_selected_tool(false),
        KeyCode::Char(']') => state.step_selected_tool(true),
        KeyCode::Char('o') | KeyCode::Enter if state.open_tool_output(None) => {
            state.trigger_modal_scrim();
        }
        // `v` views the image on screen (or the newest) full-screen.
        KeyCode::Char('v') => modals_image::view_image_from_chat(state),
        _ => {}
    }
}

/// `m` in the chat pane: actions for the newest message (`←` / `→` step through them).
async fn handle_chat_message_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) -> bool {
    if key.code == KeyCode::Char('m') && key.modifiers.is_empty() {
        actions::open_message_actions(None, state, client_tx).await;
        if matches!(state.modal, Modal::MessageActions { .. }) {
            state.trigger_modal_scrim();
        }
        return true;
    }
    false
}

async fn handle_composer_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    // Only composer typing delays prompt auto-focus; keys that answer a focused prompt
    // do not, so chained prompts take focus one after another.
    state.last_key_at = Some(std::time::Instant::now());
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('j') => {
                state.composer_insert_char('\n');
                return;
            }
            KeyCode::Char('u') => {
                state.composer_clear();
                return;
            }
            KeyCode::Char('w') => {
                state.composer_delete_word();
                return;
            }
            KeyCode::Char('a') => {
                state.composer_home();
                return;
            }
            KeyCode::Char('d') => {
                state.composer_delete();
                return;
            }
            // Unbound Ctrl+letter chords never insert their letter into the draft.
            KeyCode::Char(_) if !key.modifiers.contains(KeyModifiers::ALT) => return,
            _ => {}
        }
    }

    match key.code {
        KeyCode::Enter if is_newline_enter(&key) => {
            state.composer_insert_char('\n');
        }
        // Universal fallback for terminals that send a bare Enter for Shift+Enter: a trailing
        // backslash right before the cursor turns Enter into a newline.
        KeyCode::Enter if state.composer_take_backslash_before_cursor() => {
            state.composer_insert_char('\n');
        }
        KeyCode::Enter => {
            let raw_text = state.composer.trim().to_owned();
            if raw_text.is_empty() && state.pending_attachments.is_empty() {
                return;
            }
            let text = state.composer_expand_pasted_text(&raw_text);
            state.composer_push_history(&raw_text);
            state.composer_clear();

            if let Some(cmd) = parse_slash_command(&text) {
                execute_slash_command(cmd, state, client_tx).await;
                return;
            }

            let attachments = std::mem::take(&mut state.pending_attachments);
            send_user_message(text, state.inbox_mode, attachments, state, client_tx).await;
        }
        KeyCode::Backspace => {
            if state.composer.is_empty()
                && let Some(removed) = state.pending_attachments.pop()
            {
                state.status_banner = Some(format!("Removed {}", removed.filename()));
            } else {
                state.composer_backspace();
                request_context_ref_completions(state, client_tx).await;
            }
        }
        KeyCode::Delete => state.composer_delete(),
        KeyCode::Up => state.composer_move_up(),
        KeyCode::Down => state.composer_move_down(),
        KeyCode::Left => state.composer_move_left(),
        KeyCode::Right => state.composer_move_right(),
        KeyCode::Home => state.composer_home(),
        KeyCode::End => state.composer_end(),
        KeyCode::PageUp => state.scroll_up(10),
        KeyCode::PageDown => state.scroll_down(10),
        KeyCode::Char(c) => {
            state.composer_insert_char(c);
            request_context_ref_completions(state, client_tx).await;
        }
        _ => {}
    }
}
