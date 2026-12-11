//! Core modal overlays: Onboarding, Create/Edit Bot, Model/Effort/Mode pickers,
//! Create Thread, Fork Session, Search, Delete Bot, Command Palette, and Help.

use hespa_proto::{
    DEFAULT_PERMISSION_MODE, EngineKind, EngineReadiness, PermissionMode, ReasoningEffort,
    SandboxMode,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};

use super::modals_evo::draw_evolution_modal;
use super::modals_playbooks::draw_playbooks_modal;
use super::modals_prompts::{draw_plan_modal, draw_question_modal};
use super::modals_tasks::draw_tasks_modal;
use super::modals_update::{draw_updates_modal, draw_whats_new_modal};
use super::modals_v03::draw_v03_modal;
use super::modals_v04::draw_v04_modal;
use super::readiness::{permission_choice_label, permission_explainer, readiness_lines};
use super::{
    centered_rect, help_row, modal_block, modal_field, modal_hint, modal_selector, truncate,
};
use crate::app::{
    AppState, MODE_PICKER_CHOICES, MenuCategory, Modal, ONBOARDING_PERMISSION_CHOICES,
    OnboardingEngine, PERMISSION_CHOICES, PROFILE_CHOICES, SANDBOX_MODE_CHOICES, effort_hint,
    fuzzy_filter_commands, permission_hint, profile_choice_label,
};
use crate::fx::apply_backdrop_scrim;

/// Renders Full-Canvas Workspace Views cleanly inside the main right-hand pane
/// next to the persistent Sidebar (1:1 layout parity with the Web PWA).
pub(super) fn draw_full_canvas_view(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    match &state.modal {
        Modal::Kanban { .. } | Modal::Hooks { .. } => {
            draw_v04_modal(frame, area, state);
        }
        Modal::Playbooks {
            tab,
            selected_row,
            scroll,
            mode,
        } => {
            draw_playbooks_modal(frame, area, state, *tab, *selected_row, *scroll, mode);
        }
        Modal::Evolution { .. } => {
            draw_evolution_modal(frame, area, state);
        }
        Modal::NeedsYou { .. } | Modal::Mission { .. } => {
            super::modals_cockpit::draw_cockpit_view(frame, area, state);
        }
        Modal::ConfigIssues { selected } => {
            super::modals_config::draw_config_issues(frame, area, state, *selected);
        }
        Modal::Maintenance { confirm_vacuum } => {
            super::modals_maintenance::draw_maintenance(frame, area, state, *confirm_vacuum);
        }
        Modal::DiffView { .. }
        | Modal::Memory { .. }
        | Modal::Rooms { .. }
        | Modal::Jobs { .. }
        | Modal::Postfach { .. }
        | Modal::Audit { .. }
        | Modal::Hosts { .. }
        | Modal::Library { .. }
        | Modal::Knowledge { .. }
        | Modal::Quota => {
            draw_v03_modal(frame, area, state);
        }
        _ => {}
    }
}

/// Renders true centered floating dialogs over a smooth dimmed Backdrop Scrim.
pub(super) fn draw_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    // Smooth 55% architectural backdrop dimming behind every floating dialog.
    apply_backdrop_scrim(
        frame.buffer_mut(),
        area,
        t.bg,
        state.motion.scrim_progress(),
    );

    match &state.modal {
        Modal::Onboarding {
            step,
            name,
            workspace,
            engine_idx,
            perm_idx,
            field,
            ..
        } => {
            if *step == 0 {
                let block = modal_block(" Onboarding ", t);
                let engines = state.effective_engines();
                let ready_count = engines.iter().filter(|e| e.available).count();

                let mut lines = vec![
                    Line::from(""),
                    Line::from(vec![
                        Span::styled(
                            "  Step 1 of 3 · Engines & Theme",
                            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("   ({ready_count} ready)"),
                            Style::default().fg(if ready_count > 0 {
                                t.success
                            } else {
                                t.warning
                            }),
                        ),
                    ]),
                    Line::from(""),
                ];
                let mut rows: Vec<(String, EngineReadiness, String)> = engines
                    .iter()
                    .map(|eng| {
                        let readiness = if state.engines.is_empty() {
                            // Before the daemon reported its engines (fallback list).
                            if eng.available {
                                EngineReadiness::Ready
                            } else {
                                EngineReadiness::NotInstalled
                            }
                        } else {
                            eng.readiness()
                        };
                        let detail = match readiness {
                            EngineReadiness::Ready => {
                                match (eng.version.as_deref(), eng.models.len()) {
                                    (Some(v), n) if n > 0 => {
                                        let noun = if n == 1 { "model" } else { "models" };
                                        format!("{v} ({n} {noun})")
                                    }
                                    (Some(v), _) => v.to_owned(),
                                    (None, n) if n > 0 => {
                                        let noun = if n == 1 { "model" } else { "models" };
                                        format!("({n} {noun})")
                                    }
                                    (None, _) => String::new(),
                                }
                            }
                            _ => eng
                                .engine
                                .fix_command(readiness)
                                .unwrap_or_default()
                                .to_owned(),
                        };
                        (eng.engine.display_name().to_owned(), readiness, detail)
                    })
                    .collect();
                let endpoint = hespa_proto::endpoint_readiness(&state.engines);
                rows.push((
                    "OpenAI-compatible".to_owned(),
                    endpoint,
                    if endpoint.blocks_creation() {
                        hespa_proto::OPENCODE_INSTALL_COMMAND.to_owned()
                    } else {
                        "endpoint via OpenCode (Venice, Ollama, …)".to_owned()
                    },
                ));
                for (name, readiness, detail) in rows {
                    let (badge, badge_color) = match readiness {
                        EngineReadiness::Ready => ("● ready    ", t.success),
                        EngineReadiness::NeedsSignIn => ("◐ sign in  ", t.warning),
                        EngineReadiness::NotInstalled => ("○ missing  ", t.text_muted),
                        EngineReadiness::Unknown => ("· unchecked", t.text_muted),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("  {:<18}", truncate(&name, 18)),
                            Style::default().fg(t.text),
                        ),
                        Span::styled(badge, Style::default().fg(badge_color)),
                        Span::styled(
                            format!("  {}", truncate(&detail, 44)),
                            Style::default().fg(t.text_muted),
                        ),
                    ]));
                }
                lines.push(Line::from(""));
                lines.push(Line::from(vec![
                    Span::styled("  Theme       : ", Style::default().fg(t.text_muted)),
                    Span::styled(
                        t.name.clone(),
                        Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        "   (press `t` to cycle 6 themes)",
                        Style::default().fg(t.text_muted),
                    ),
                ]));
                lines.push(Line::from(Span::styled(
                    "  Tip         : Run `hespa onboard` in your shell to auto-install CLIs.",
                    Style::default().fg(t.text_muted),
                )));
                lines.push(Line::from(""));
                lines.push(modal_hint("Enter continue   t cycle theme   Esc skip", t));
                let popup = centered_rect(80, lines.len() as u16 + 2, area);
                state.last_floating_modal_rect.set(popup);
                frame.render_widget(Clear, popup);
                frame.render_widget(Paragraph::new(lines).block(block), popup);
            } else {
                let block = modal_block(" Onboarding ", t);
                let width = 70_usize;

                let engine_choices = state.onboarding_engine_choices();
                let choice = engine_choices
                    .get(*engine_idx)
                    .copied()
                    .unwrap_or(OnboardingEngine::Cli(EngineKind::ClaudeCode));
                let (readiness, fix) = state.onboarding_readiness(choice);
                let perm = ONBOARDING_PERMISSION_CHOICES
                    .get(*perm_idx)
                    .copied()
                    .unwrap_or(DEFAULT_PERMISSION_MODE);
                let valid = !name.trim().is_empty() && !workspace.trim().is_empty();

                let mut lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        "  Step 2 of 3 · First Bot",
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                    )),
                    Line::from(""),
                    modal_field("Name", name, *field == 0, t),
                    Line::from(""),
                    modal_field("Workspace", workspace, *field == 1, t),
                    Line::from(""),
                    modal_selector("Engine", choice.label(), *field == 2, t),
                ];
                lines.extend(readiness_lines(readiness, fix, width, t));
                lines.push(Line::from(""));
                lines.push(modal_selector(
                    "Permissions",
                    &permission_choice_label(perm),
                    *field == 3,
                    t,
                ));
                lines.extend(permission_explainer(perm, width, t));
                lines.push(Line::from(""));
                if readiness.blocks_creation() {
                    lines.push(Line::from(Span::styled(
                        "  Install the engine first, or pick another one with ←/→.",
                        Style::default().fg(t.danger),
                    )));
                } else if !valid {
                    lines.push(Line::from(Span::styled(
                        "  Name and workspace are required.",
                        Style::default().fg(t.warning),
                    )));
                } else if choice == OnboardingEngine::Endpoint {
                    lines.push(modal_hint(
                        "Tab next   ←/→ select   Enter endpoint details   Esc cancel",
                        t,
                    ));
                } else {
                    lines.push(modal_hint(
                        "Tab next   ←/→ select   Enter create   Esc cancel",
                        t,
                    ));
                }
                let popup = centered_rect(width as u16 + 4, lines.len() as u16 + 2, area);
                state.last_floating_modal_rect.set(popup);
                frame.render_widget(Clear, popup);
                frame.render_widget(Paragraph::new(lines).block(block), popup);
            }
        }
        Modal::CreateBot {
            name,
            workspace,
            engine_idx,
            persona,
            model_idx,
            perm_idx,
            acp_agent,
            field,
            ..
        } => {
            let engine_choices = state.visible_engine_choices(None);
            let is_acp = engine_choices.get(*engine_idx) == Some(&EngineKind::Acp);
            let width = 66_usize;
            let block = modal_block(" New Bot ", t);

            let engine = engine_choices
                .get(*engine_idx)
                .copied()
                .unwrap_or(EngineKind::ClaudeCode);
            let engine_label = engine.display_name();
            let readiness = state.engine_readiness(engine, acp_agent);
            let model_choices = state.models_for_engine(engine);
            let model_label = truncate(
                model_choices
                    .get(*model_idx)
                    .map_or("default", |(lbl, _)| lbl.as_str()),
                38,
            );
            let perm = PERMISSION_CHOICES
                .get(*perm_idx)
                .copied()
                .unwrap_or(DEFAULT_PERMISSION_MODE);

            let mut lines = vec![
                Line::from(""),
                modal_field("Name", name, *field == 0, t),
                Line::from(""),
                modal_field("Workspace", workspace, *field == 1, t),
                Line::from(""),
                modal_selector("Engine", engine_label, *field == 2, t),
            ];
            lines.extend(readiness_lines(
                readiness,
                engine.fix_command(readiness),
                width,
                t,
            ));
            lines.extend([
                Line::from(""),
                modal_field("Persona", persona, *field == 3, t),
                Line::from(""),
                modal_selector("Model", &model_label, *field == 4, t),
                Line::from(""),
                modal_selector(
                    "Permissions",
                    &permission_choice_label(perm),
                    *field == 5,
                    t,
                ),
            ]);
            lines.extend(permission_explainer(perm, width, t));
            lines.push(Line::from(""));
            if is_acp {
                push_acp_agent_lines(&mut lines, state, acp_agent, *field == 6, t);
            }
            lines.push(modal_hint(
                "Tab next   ←/→ select   Enter create   Ctrl+E endpoint bot   Esc cancel",
                t,
            ));
            let popup = centered_rect(width as u16 + 4, lines.len() as u16 + 2, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::EndpointBot(form) => {
            super::modals_endpoint::draw_endpoint_bot(frame, area, state, form);
        }
        Modal::EndpointModels { bot_id, picker } => {
            super::modals_endpoint::draw_endpoint_switch(frame, area, state, *bot_id, picker);
        }
        Modal::EditBot {
            bot_name,
            original_engine,
            engine_idx,
            persona,
            model_idx,
            original_model,
            effort_idx,
            perm_idx,
            sandbox_idx,
            sandbox_network_none,
            acp_agent,
            profile_idx,
            field,
            ..
        } => {
            let edit_choices = state.visible_engine_choices(Some(*original_engine));
            let is_acp = edit_choices.get(*engine_idx) == Some(&EngineKind::Acp);
            let is_agy = edit_choices.get(*engine_idx) == Some(&EngineKind::Antigravity);
            let block = modal_block(" Edit Bot ", t);

            let engine_choices = state.visible_engine_choices(Some(*original_engine));
            let engine = engine_choices
                .get(*engine_idx)
                .copied()
                .unwrap_or(*original_engine);
            let engine_label = engine.display_name();
            let model_choices =
                state.models_for_edit_bot(engine, *original_engine, original_model.as_deref());
            let model_label = truncate(
                model_choices
                    .get(*model_idx)
                    .map_or("default", |(lbl, _)| lbl.as_str()),
                38,
            );
            let effort_label = ReasoningEffort::ALL
                .get(*effort_idx)
                .copied()
                .unwrap_or(ReasoningEffort::Default)
                .as_str();
            let perm = PERMISSION_CHOICES
                .get(*perm_idx)
                .copied()
                .unwrap_or(DEFAULT_PERMISSION_MODE);
            let readiness = state.engine_readiness(engine, acp_agent);
            let sandbox_label = SANDBOX_MODE_CHOICES
                .get(*sandbox_idx)
                .copied()
                .unwrap_or(SandboxMode::Off)
                .as_str();
            let network_label = if *sandbox_network_none {
                "none (--network none)"
            } else {
                "allow"
            };

            let mut lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  {bot_name}"),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_selector("Engine", engine_label, *field == 0, t),
            ];
            lines.extend(readiness_lines(
                readiness,
                engine.fix_command(readiness),
                66,
                t,
            ));
            lines.extend([
                Line::from(""),
                modal_field("Persona", persona, *field == 1, t),
                Line::from(""),
                modal_selector("Model", &model_label, *field == 2, t),
                Line::from(""),
                modal_selector("Effort", effort_label, *field == 3, t),
                Line::from(""),
                modal_selector(
                    "Permissions",
                    &permission_choice_label(perm),
                    *field == 4,
                    t,
                ),
            ]);
            lines.extend(permission_explainer(perm, 66, t));
            lines.extend([
                Line::from(""),
                modal_selector("Sandbox", sandbox_label, *field == 5, t),
                Line::from(""),
                modal_selector("Network", network_label, *field == 6, t),
                Line::from(""),
            ]);
            if is_acp {
                push_acp_agent_lines(&mut lines, state, acp_agent, *field == 7, t);
            }
            if is_agy {
                let choice = PROFILE_CHOICES.get(*profile_idx).copied().unwrap_or(None);
                lines.push(modal_selector(
                    "Profile",
                    profile_choice_label(choice),
                    *field == 7,
                    t,
                ));
                lines.push(Line::from(Span::styled(
                    "  isolated: own skills, commands and MCP servers; same sign-in",
                    Style::default().fg(t.text_muted),
                )));
                lines.push(Line::from(""));
            }
            lines.push(modal_hint(
                "Tab next   ←/→ select   Enter save   Esc cancel",
                t,
            ));
            let popup = centered_rect(70, lines.len() as u16 + 2, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::ModelPicker { selected, custom } => {
            let active_engine = state
                .active_bot()
                .map_or(EngineKind::ClaudeCode, |b| b.engine);
            let choices = state.models_for_engine(active_engine);
            let current_model = state.active_bot().and_then(|b| b.model.as_deref());
            let selected_idx = (*selected).min(choices.len().saturating_sub(1));
            let using_custom = !custom.trim().is_empty();

            let max_rows = area.height.saturating_sub(12).clamp(4, 12) as usize;
            let visible_count = choices.len().min(max_rows);
            let has_scroll = choices.len() > visible_count;
            let scroll_start = if selected_idx >= visible_count {
                selected_idx + 1 - visible_count
            } else {
                0
            };
            let scroll_end = (scroll_start + visible_count).min(choices.len());

            let popup_w = 68.min(area.width.saturating_sub(4)).max(44);
            let extra_scroll_line = u16::from(has_scroll);
            let popup_h = (visible_count as u16 + 7 + extra_scroll_line)
                .min(area.height.saturating_sub(2))
                .max(10);
            let popup = centered_rect(popup_w, popup_h, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let title = format!(" Switch Model · {} ", active_engine.display_name());
            let block = modal_block(&title, t);

            let inner_w = popup_w.saturating_sub(4) as usize;
            let mut lines = vec![Line::from("")];
            for (idx, (label, value)) in choices
                .iter()
                .enumerate()
                .skip(scroll_start)
                .take(scroll_end - scroll_start)
            {
                let is_sel = !using_custom && idx == selected_idx;
                let is_cur = value.as_deref() == current_model;
                let badge = if is_cur { " ● active" } else { "" };
                let id_suffix = value
                    .as_deref()
                    .filter(|id| !label.eq_ignore_ascii_case(id))
                    .map(|id| format!(" ({id})"))
                    .unwrap_or_default();
                let avail_text = inner_w.saturating_sub(3 + badge.chars().count());
                let main_label = truncate(label, avail_text.min(28));
                let rem = avail_text.saturating_sub(main_label.chars().count());
                let muted_id = if rem >= 4 && !id_suffix.is_empty() {
                    truncate(&id_suffix, rem)
                } else {
                    String::new()
                };

                lines.push(Line::from(vec![
                    Span::styled(
                        if is_sel { " ▸ " } else { "   " },
                        Style::default().fg(t.accent),
                    ),
                    Span::styled(
                        main_label,
                        Style::default()
                            .fg(if is_sel { t.accent } else { t.text })
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(muted_id, Style::default().fg(t.text_muted)),
                    Span::styled(badge, Style::default().fg(t.success)),
                ]));
            }
            if has_scroll {
                lines.push(Line::from(Span::styled(
                    format!(
                        "   Showing {}–{} of {}",
                        scroll_start + 1,
                        scroll_end,
                        choices.len()
                    ),
                    Style::default().fg(t.text_muted),
                )));
            }
            lines.push(Line::from(""));
            lines.push(modal_field("Custom", custom, true, t));
            lines.push(Line::from(""));
            lines.push(modal_hint(
                "↑/↓ select   type custom   Enter apply   Esc close",
                t,
            ));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::EffortPicker { selected } => {
            let popup = centered_rect(52, 12, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = modal_block(" Reasoning Effort ", t);
            let current_effort = state
                .active_bot()
                .map_or(ReasoningEffort::Default, |b| b.effort);
            let selected_idx = (*selected).min(ReasoningEffort::ALL.len().saturating_sub(1));

            let mut lines = vec![Line::from("")];
            for (idx, &effort) in ReasoningEffort::ALL.iter().enumerate() {
                let is_sel = idx == selected_idx;
                let is_cur = effort == current_effort;
                let name = effort.as_str();
                lines.push(Line::from(vec![
                    Span::styled(
                        if is_sel { " ▸ " } else { "   " },
                        Style::default().fg(t.accent),
                    ),
                    Span::styled(
                        format!("{name:<10}"),
                        Style::default()
                            .fg(if is_sel { t.accent } else { t.text })
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled("— ", Style::default().fg(t.border)),
                    Span::styled(
                        format!("{:<18}", effort_hint(effort)),
                        Style::default().fg(if is_sel { t.text } else { t.text_muted }),
                    ),
                    Span::styled(
                        if is_cur { "●" } else { "" },
                        Style::default().fg(t.success),
                    ),
                ]));
            }
            lines.push(Line::from(""));
            lines.push(modal_hint("↑/↓ select   Enter apply   Esc close", t));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::ModePicker { selected } => {
            let popup = centered_rect(56, 10, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = modal_block(" Permission Mode ", t);
            let current_mode = state
                .active_bot()
                .map_or(PermissionMode::BypassPermissions, |b| b.permissions);
            let selected_idx = (*selected).min(MODE_PICKER_CHOICES.len().saturating_sub(1));

            let mut lines = vec![Line::from("")];
            for (idx, &mode) in MODE_PICKER_CHOICES.iter().enumerate() {
                let is_sel = idx == selected_idx;
                let is_cur = mode == current_mode;
                let name = mode.as_cli_arg();
                lines.push(Line::from(vec![
                    Span::styled(
                        if is_sel { " ▸ " } else { "   " },
                        Style::default().fg(t.accent),
                    ),
                    Span::styled(
                        format!("{name:<19}"),
                        Style::default()
                            .fg(if is_sel { t.accent } else { t.text })
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled("— ", Style::default().fg(t.border)),
                    Span::styled(
                        format!("{:<24}", permission_hint(mode)),
                        Style::default().fg(if is_sel { t.text } else { t.text_muted }),
                    ),
                    Span::styled(
                        if is_cur { "●" } else { "" },
                        Style::default().fg(t.success),
                    ),
                ]));
            }
            lines.push(Line::from(""));
            lines.push(modal_hint(
                "↑/↓ select   Shift+Tab quick cycle   Enter apply   Esc close",
                t,
            ));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::CreateThread { title, worktree } => {
            let popup = centered_rect(56, 9, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let heading = if *worktree {
                " Worktree Thread "
            } else {
                " New Thread "
            };
            let block = modal_block(heading, t);
            let mode_str = if *worktree {
                "⎇ isolated git worktree"
            } else {
                "standard thread"
            };
            let lines = vec![
                Line::from(""),
                modal_field("Title", title, true, t),
                Line::from(""),
                Line::from(vec![
                    Span::styled("  Mode      : ", Style::default().fg(t.text_muted)),
                    Span::styled(mode_str, Style::default().fg(t.accent_secondary)),
                ]),
                Line::from(""),
                modal_hint("Tab toggle worktree   Enter create   Esc cancel", t),
            ];
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::ForkSession { title } => {
            let popup = centered_rect(56, 8, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = modal_block(" Fork Session ", t);
            let lines = vec![
                Line::from(""),
                modal_field("Title", title, true, t),
                Line::from(""),
                modal_hint("Enter fork   Esc cancel", t),
            ];
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::MessageActions { seq, selected } => {
            use crate::app::message_actions::{MessageRole, message_preview};
            let actions = state.message_actions_for(*seq);
            let popup = centered_rect(64, (actions.len() as u16).saturating_add(8), area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = modal_block(" Message ", t);
            let width = usize::from(popup.width.saturating_sub(6));
            let (who, preview) = state.chat_message(*seq).map_or_else(
                || ("Message", String::new()),
                |m| {
                    (
                        if m.role == MessageRole::User {
                            "You"
                        } else {
                            "Reply"
                        },
                        message_preview(&m.text, width.saturating_sub(12)),
                    )
                },
            );
            let mut lines = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        format!("  #{seq} {who}  "),
                        Style::default()
                            .fg(t.text_muted)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(preview, Style::default().fg(t.text)),
                ]),
                Line::from(""),
            ];
            let clamped = (*selected).min(actions.len().saturating_sub(1));
            for (i, action) in actions.iter().enumerate() {
                let is_sel = i == clamped;
                let bg = if is_sel {
                    t.surface_active
                } else {
                    t.surface_elevated
                };
                lines.push(
                    Line::from(vec![
                        Span::styled(
                            if is_sel { "  ▎" } else { "   " },
                            Style::default().fg(t.text).bg(bg),
                        ),
                        Span::styled(
                            format!("{} ", action.key()),
                            Style::default().fg(t.accent_secondary).bg(bg),
                        ),
                        Span::styled(
                            format!("{:<22}", action.label()),
                            Style::default().fg(t.text).bg(bg).add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                        ),
                        Span::styled(action.hint(), Style::default().fg(t.text_muted).bg(bg)),
                    ])
                    .style(Style::default().bg(bg)),
                );
            }
            lines.push(Line::from(""));
            lines.push(modal_hint(
                "↑/↓ action   ←/→ message   Enter or key run   Esc close",
                t,
            ));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::RenameSession { title, .. } => {
            let popup = centered_rect(56, 8, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = modal_block(" Rename Thread ", t);
            let lines = vec![
                Line::from(""),
                modal_field("Title", title, true, t),
                Line::from(""),
                modal_hint("Enter save   Esc cancel", t),
            ];
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::ConfirmDeleteSession { title, .. } => {
            let popup = centered_rect(54, 8, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .title(Span::styled(
                    " Delete Thread ",
                    Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(t.danger))
                .style(Style::default().bg(t.surface_elevated));
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        "  Delete `{}`? Thread history will be removed.",
                        truncate(title, 34)
                    ),
                    Style::default().fg(t.text),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        "  y",
                        Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" confirm   ", Style::default().fg(t.text_muted)),
                    Span::styled("Esc", Style::default().fg(t.accent)),
                    Span::styled(" cancel", Style::default().fg(t.text_muted)),
                ]),
            ];
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::Search { query, selected } => {
            let popup = centered_rect(74, 19, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = modal_block(" Search ", t);

            let mut lines = vec![
                modal_field("Query", query, true, t),
                Line::from(Span::styled(
                    " ────────────────────────────────────────────────────────────",
                    Style::default().fg(t.border),
                )),
            ];
            let selected_idx = (*selected).min(state.search_hits.len().saturating_sub(1));
            if state.search_hits.is_empty() {
                lines.push(Line::from(Span::styled(
                    "  Press Enter to search message history.",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                for (i, hit) in state.search_hits.iter().take(12).enumerate() {
                    let prefix = if i == selected_idx { " ▸ " } else { "   " };
                    let color = if i == selected_idx { t.accent } else { t.text };
                    lines.push(Line::from(vec![
                        Span::styled(prefix, Style::default().fg(t.accent)),
                        Span::styled(
                            format!("[{} #{}] ", hit.ts.format("%m-%d %H:%M"), hit.seq),
                            Style::default().fg(t.text_muted),
                        ),
                        Span::styled(truncate(&hit.snippet, 60), Style::default().fg(color)),
                    ]));
                }
            }
            lines.push(Line::from(""));
            lines.push(modal_hint(
                "Enter search · open at message   ↑/↓ select   Esc close",
                t,
            ));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::ConfirmDeleteBot { bot_name, .. } => {
            let popup = centered_rect(52, 8, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .title(Span::styled(
                    " Delete Bot ",
                    Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(t.danger))
                .style(Style::default().bg(t.surface_elevated));
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  Delete `{bot_name}`? Workspace files remain on disk."),
                    Style::default().fg(t.text),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        "  y",
                        Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" confirm   ", Style::default().fg(t.text_muted)),
                    Span::styled("Esc", Style::default().fg(t.accent)),
                    Span::styled(" cancel", Style::default().fg(t.text_muted)),
                ]),
            ];
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::CommandPalette { query, selected } => {
            draw_command_palette(frame, area, state, query, *selected);
        }
        Modal::BotSwitcher { query, selected } => {
            draw_bot_switcher(frame, area, state, query, *selected);
        }
        Modal::Help => {
            draw_help_modal(frame, area, state);
        }
        Modal::Tasks { selected } => {
            draw_tasks_modal(frame, area, state, *selected);
        }
        Modal::Updates { selected, scroll } => {
            draw_updates_modal(frame, area, state, *selected, *scroll);
        }
        Modal::WhatsNew { scroll } => {
            draw_whats_new_modal(frame, area, state, *scroll);
        }
        Modal::Devices { selected } => {
            super::modals_devices::draw_devices_modal(frame, area, state, *selected);
        }
        Modal::Channels { selected } => {
            super::modals_channels::draw_channels_modal(frame, area, state, *selected);
        }
        Modal::Identities { selected } => {
            super::modals_identity::draw_identities_modal(frame, area, state, *selected);
        }
        Modal::Hub { selected, mode } => {
            super::modals_hub::draw_hub_modal(frame, area, state, *selected, mode);
        }
        Modal::RecipeGallery {
            bot_name,
            selected,
            picked,
        } => {
            super::modals_catalog::draw_recipe_gallery(
                frame,
                area,
                state,
                bot_name.as_deref(),
                *selected,
                picked,
            );
        }
        Modal::Question(draft) => {
            draw_question_modal(frame, area, state, draft);
        }
        Modal::PlanReview(draft) => {
            draw_plan_modal(frame, area, state, draft);
        }
        Modal::OutputPager(pager) => {
            super::modals_pager::draw_output_pager(frame, area, state, pager);
        }
        Modal::ImageViewer(viewer) => {
            crate::images::draw_image_viewer(frame, area, state, viewer);
        }
        Modal::Kanban { .. } | Modal::Hooks { .. } => {
            draw_v04_modal(frame, area, state);
        }
        Modal::Playbooks {
            tab,
            selected_row,
            scroll,
            mode,
        } => {
            draw_playbooks_modal(frame, area, state, *tab, *selected_row, *scroll, mode);
        }
        Modal::Evolution { .. } => {
            draw_evolution_modal(frame, area, state);
        }
        Modal::None => {}
        _ => {
            draw_v03_modal(frame, area, state);
        }
    }
}

/// ACP agent field of the bot modals: preset name (←/→ cycles detected presets) or a
/// custom command line, with a one-line status of what it resolves to.
fn push_acp_agent_lines(
    lines: &mut Vec<Line<'static>>,
    state: &AppState,
    input: &str,
    active: bool,
    t: &crate::theme::Theme,
) {
    let presets = state.acp_presets();
    let trimmed = input.trim();
    lines.push(modal_field("ACP agent", input, active, t));
    let (status, color) = match presets.iter().find(|p| p.name == trimmed) {
        Some(p) if p.available => (
            format!(
                "preset · {} {}{}",
                p.command,
                p.args.join(" "),
                p.version
                    .as_deref()
                    .map(|v| format!(" · {v}"))
                    .unwrap_or_default()
            ),
            t.success,
        ),
        Some(p) => (
            format!("preset · `{}` not found on PATH", p.command),
            t.warning,
        ),
        None if trimmed.is_empty() => {
            let names: Vec<&str> = presets.iter().map(|p| p.name.as_str()).collect();
            let hint = if names.is_empty() {
                "type a command, e.g. `opencode acp`".to_owned()
            } else {
                format!("←/→ {} · or type a command", names.join(" / "))
            };
            (hint, t.text_muted)
        }
        None => ("custom command".to_owned(), t.text_muted),
    };
    lines.push(Line::from(Span::styled(
        format!("                  {}", truncate(&status, 46)),
        Style::default().fg(color),
    )));
    lines.push(Line::from(""));
}

fn draw_command_palette(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    query: &str,
    selected: usize,
) {
    let t = &state.theme;
    let popup_h = area.height.saturating_sub(2).clamp(14, 28);
    let popup = centered_rect(78, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Menu ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let matches = fuzzy_filter_commands(query);
    let selected_idx = selected.min(matches.len().saturating_sub(1));

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2), // Filter + divider
            Constraint::Min(4),    // Categorized items
            Constraint::Length(1), // Quiet hint
        ])
        .split(inner);

    let header_lines = vec![
        modal_field("Filter", query, true, t),
        Line::from(Span::styled(
            " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
            Style::default().fg(t.border),
        )),
    ];
    frame.render_widget(Paragraph::new(header_lines), layout[0]);

    if matches.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  No matching items.",
                Style::default().fg(t.text_muted),
            ))),
            layout[1],
        );
    } else if query.trim().is_empty() && inner.width >= 68 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(layout[1]);

        let build_col =
            |cats: &[MenuCategory], col_w: usize| -> (Vec<Line<'static>>, Option<usize>) {
                let mut out = Vec::new();
                let mut sel_line: Option<usize> = None;
                for (cat_pos, &cat) in cats.iter().enumerate() {
                    if cat_pos > 0 {
                        out.push(Line::from(""));
                    }
                    out.push(Line::from(Span::styled(
                        format!("  {}", cat.title().to_ascii_uppercase()),
                        Style::default()
                            .fg(t.text_muted)
                            .add_modifier(Modifier::BOLD),
                    )));
                    for (i, cmd) in matches.iter().enumerate() {
                        if cmd.category != cat {
                            continue;
                        }
                        let active = i == selected_idx;
                        if active {
                            sel_line = Some(out.len());
                        }
                        let row_bg = if active {
                            t.surface_active
                        } else {
                            t.surface_elevated
                        };
                        let label_style = if active {
                            Style::default()
                                .fg(t.text)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(t.text).bg(row_bg)
                        };
                        let sc_len = cmd.shortcut.chars().count();
                        let avail_label = col_w.saturating_sub(5 + sc_len).max(8);
                        let lbl = truncate(cmd.label, avail_label);
                        let gap = col_w
                            .saturating_sub(4 + lbl.chars().count() + sc_len)
                            .max(1);
                        out.push(
                            Line::from(vec![
                                Span::styled(
                                    if active { " ▎ " } else { "   " },
                                    Style::default().fg(t.text).bg(row_bg),
                                ),
                                Span::styled(lbl, label_style),
                                Span::styled(" ".repeat(gap), Style::default().bg(row_bg)),
                                Span::styled(
                                    cmd.shortcut,
                                    Style::default().fg(t.text_muted).bg(row_bg),
                                ),
                            ])
                            .style(Style::default().bg(row_bg)),
                        );
                    }
                }
                (out, sel_line)
            };

        let list_h = cols[0].height as usize;
        let scroll_col = |lines: Vec<Line<'static>>, sel: Option<usize>| -> Vec<Line<'static>> {
            let scroll_top = match sel {
                Some(s) if list_h > 0 && s >= list_h => s + 1 - list_h,
                _ => 0,
            };
            lines.into_iter().skip(scroll_top).take(list_h).collect()
        };

        let (left_lines, left_sel) = build_col(
            &[MenuCategory::Workspace, MenuCategory::Network],
            cols[0].width as usize,
        );
        let (right_lines, right_sel) = build_col(
            &[MenuCategory::Automation, MenuCategory::System],
            cols[1].width as usize,
        );
        frame.render_widget(Paragraph::new(scroll_col(left_lines, left_sel)), cols[0]);
        frame.render_widget(Paragraph::new(scroll_col(right_lines, right_sel)), cols[1]);
    } else {
        let mut body_lines: Vec<Line<'static>> = Vec::new();
        let mut selected_line: usize = 0;

        if query.trim().is_empty() {
            let mut current_cat: Option<MenuCategory> = None;
            for (i, cmd) in matches.iter().enumerate() {
                if current_cat != Some(cmd.category) {
                    current_cat = Some(cmd.category);
                    body_lines.push(Line::from(Span::styled(
                        format!("  {}", cmd.category.title().to_ascii_uppercase()),
                        Style::default()
                            .fg(t.text_muted)
                            .add_modifier(Modifier::BOLD),
                    )));
                }
                let active = i == selected_idx;
                if active {
                    selected_line = body_lines.len();
                }
                let label_style = if active {
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(t.text)
                };
                body_lines.push(Line::from(vec![
                    Span::styled(
                        if active { " ▸ " } else { "   " },
                        Style::default().fg(t.accent),
                    ),
                    Span::styled(format!("{:<28}", cmd.label), label_style),
                    Span::styled(cmd.shortcut, Style::default().fg(t.text_muted)),
                ]));
            }
        } else {
            for (i, cmd) in matches.iter().enumerate() {
                let active = i == selected_idx;
                if active {
                    selected_line = body_lines.len();
                }
                let label_style = if active {
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(t.text)
                };
                body_lines.push(Line::from(vec![
                    Span::styled(
                        if active { " ▸ " } else { "   " },
                        Style::default().fg(t.accent),
                    ),
                    Span::styled(format!("{:<26}", cmd.label), label_style),
                    Span::styled(
                        format!("{:<12}", cmd.category.title()),
                        Style::default().fg(t.accent_secondary),
                    ),
                    Span::styled(cmd.shortcut, Style::default().fg(t.text_muted)),
                ]));
            }
        }

        let list_h = layout[1].height as usize;
        let scroll_top = if list_h > 0 && selected_line >= list_h {
            selected_line + 1 - list_h
        } else {
            0
        };
        let visible_body: Vec<Line<'static>> = body_lines
            .into_iter()
            .skip(scroll_top)
            .take(list_h)
            .collect();
        frame.render_widget(Paragraph::new(visible_body), layout[1]);
    }

    frame.render_widget(
        Paragraph::new(modal_hint("↑/↓ select   Enter run   Esc close", t)),
        layout[2],
    );
}

fn draw_bot_switcher(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    query: &str,
    selected: usize,
) {
    let t = &state.theme;
    let popup_h = area.height.saturating_sub(4).clamp(10, 20);
    let popup = centered_rect(58, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Switch Bot / Thread ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2), // Filter + divider
            Constraint::Min(3),    // Bot/thread rows
            Constraint::Length(1), // Hint
        ])
        .split(inner);

    let hdr = vec![
        modal_field("Filter", query, true, t),
        Line::from(Span::styled(
            " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
            Style::default().fg(t.border),
        )),
    ];
    frame.render_widget(Paragraph::new(hdr), layout[0]);

    let items = state.filtered_bot_switcher_items(query);
    let selected_idx = selected.min(items.len().saturating_sub(1));
    let view_h = layout[1].height as usize;
    let scroll_top = if view_h > 0 && selected_idx >= view_h {
        selected_idx + 1 - view_h
    } else {
        0
    };

    let mut rows: Vec<Line<'static>> = Vec::new();
    if items.is_empty() {
        rows.push(Line::from(Span::styled(
            "  No matching bots or threads.",
            Style::default().fg(t.text_muted),
        )));
    } else {
        let label_w = inner.width.saturating_sub(24).clamp(14, 30) as usize;
        for (i, item) in items.iter().enumerate().skip(scroll_top).take(view_h) {
            let is_sel = i == selected_idx;
            let bg = if is_sel {
                t.surface_active
            } else {
                t.surface_elevated
            };
            let dot = if item.is_active { "● " } else { "  " };
            rows.push(
                Line::from(vec![
                    Span::styled(
                        if is_sel { " ▎ " } else { "   " },
                        Style::default().fg(t.text).bg(bg),
                    ),
                    Span::styled(dot, Style::default().fg(t.success).bg(bg)),
                    Span::styled(
                        format!("{:<label_w$} ", truncate(&item.label, label_w)),
                        Style::default()
                            .fg(if is_sel || item.is_active {
                                t.text
                            } else {
                                t.text_muted
                            })
                            .bg(bg)
                            .add_modifier(if is_sel || item.is_active {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(
                        truncate(&item.meta, 18),
                        Style::default().fg(t.text_muted).bg(bg),
                    ),
                ])
                .style(Style::default().bg(bg)),
            );
        }
    }
    frame.render_widget(Paragraph::new(rows), layout[1]);
    frame.render_widget(
        Paragraph::new(modal_hint(
            "↑/↓ select   Enter switch   Ctrl+N new bot   Esc close",
            t,
        )),
        layout[2],
    );
}

fn draw_help_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let popup_h = area.height.saturating_sub(2).clamp(19, 25);
    let popup = centered_rect(84, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Keybindings ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(1)])
        .split(inner);

    let left_lines = vec![
        Line::from(Span::styled(
            "  SHORTCUTS",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        )),
        help_row("Ctrl+K", "Main menu", t),
        help_row("Ctrl+T / /bots", "Switch bot / thread", t),
        help_row("Ctrl+L / Ctrl+G", "Model / effort", t),
        help_row("Ctrl+L (any view)", "Redraw screen (after Cmd+K)", t),
        help_row("Shift+Tab", "Cycle mode (input)", t),
        help_row("Ctrl+P", "Inbox & proposals", t),
        help_row("Ctrl+R / Ctrl+X", "Needs you · running (/needs /ps)", t),
        help_row("Ctrl+N / Ctrl+B", "New bot / thread", t),
        help_row("Ctrl+F", "Search history", t),
        help_row("Ctrl+O / Ctrl+E", "All tools / thinking", t),
        help_row("Ctrl+Y / Ctrl+V", "Copy reply / paste media", t),
        help_row("/mouse · Ctrl+\\", "Mouse capture / sidebar", t),
        help_row("Tab, then y / a / n", "Prompt: allow / always / deny", t),
        help_row("Tab, then o / Enter", "Answer Q · review plan", t),
        help_row("o / Enter (chat)", "Full tool output pager", t),
        help_row("m (chat)", "Message: copy · fork · rewind", t),
        help_row("Shift/Opt+Enter", "Newline (or Ctrl+J, \\+Enter)", t),
        help_row("Tab / Esc", "Focus / interrupt", t),
        help_row("Ctrl+C", "Clear · interrupt · 2× exit", t),
        help_row("Ctrl+D / Ctrl+Q", "Exit (Ctrl+D: empty input)", t),
        help_row("Click · drag", "Nav · cards · select & copy", t),
    ];

    let right_lines = vec![
        Line::from(Span::styled(
            "  SLASH COMMANDS & @-REFS",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        )),
        help_row("/model /effort /mode", "Pick model, effort, mode", t),
        help_row("/goal /loop", "Ralph goals & loops", t),
        help_row("/btw /bg", "Side Q · bg thread", t),
        help_row("/kanban /hooks /room", "Board · hooks · war-rooms", t),
        help_row("/playbooks /evolve", "Playbooks · self-improve (exp.)", t),
        help_row("/epic /save", "Epic DAG · export", t),
        help_row("/epic report|settings", "Epic digest · ship settings", t),
        help_row("@file @folder @diff", "Inline context refs", t),
        help_row("/memory /remember", "Facts · quick save", t),
        help_row("/channels /pairing", "Channel status · pairing", t),
        help_row("/audit /library", "Audit · skills & MCP", t),
        help_row("/rewind /diff", "Checkpoints · worktree", t),
        help_row("/tasks /quota", "Subagents & bg tasks · spend", t),
        help_row("/image", "Open latest tool image", t),
        help_row("/worktree /fork", "Git thread · fork", t),
        help_row("/attach /paste", "Attach files · clipboard", t),
        help_row("/intro /theme", "Boot anim · dark/light", t),
        help_row("/update", "Updates & what's new", t),
    ];

    if inner.width >= 76 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(layout[0]);
        frame.render_widget(Paragraph::new(left_lines), cols[0]);
        frame.render_widget(Paragraph::new(right_lines), cols[1]);
    } else {
        let mut combined = left_lines;
        combined.push(Line::from(""));
        combined.extend(right_lines);
        frame.render_widget(Paragraph::new(combined), layout[0]);
    }
    frame.render_widget(Paragraph::new(modal_hint("Esc close", t)), layout[1]);
}
