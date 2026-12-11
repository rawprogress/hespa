//! Modal keyboard handlers for core overlays (Onboarding, Bot CRUD, Model/Effort/Mode pickers,
//! Create Thread, Fork Session, Search, Delete Bot, Command Palette, and Help).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{ClientFrame, EngineKind, PermissionMode, ReasoningEffort, SandboxMode};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::actions::{
    apply_bot_effort, apply_bot_mode, apply_bot_model, create_demo_bot_from_spec,
    create_thread_now, delete_session_now, execute_command_action, fork_session_now,
    rename_session_now, run_message_action, select_bot_by_idx, slugify_folder,
    unsubscribe_if_leaving,
};
use super::modals_evo::handle_evolution_modal_key;
use super::modals_playbooks::handle_playbooks_modal_key;
use super::modals_update::{handle_updates_modal_key, handle_whats_new_key};
use super::modals_v03::handle_v03_modal_key;
use super::modals_v04::handle_v04_modal_key;
use crate::app::{
    AppState, CommandAction, Focus, HooksModalMode, HostsModalMode, JobsModalMode,
    KanbanDetailInputMode, KanbanModalMode, KnowledgeModalMode, LibraryModalMode,
    MODE_PICKER_CHOICES, MemoryModalMode, MenuCategory, Modal, ONBOARDING_PERMISSION_CHOICES,
    OnboardingEngine, PERMISSION_CHOICES, PROFILE_CHOICES, RoomsModalMode, SANDBOX_MODE_CHOICES,
    fuzzy_filter_commands,
};

/// Banner when an `ACP agent` bot is saved without a usable agent.
const ACP_AGENT_REQUIRED: &str =
    "ACP agent required: pick a preset with ←/→ or type a command (e.g. `opencode acp`)";

/// Returns `true` when an action executed from a modal requested quit.
pub(super) async fn handle_modal_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) -> bool {
    // The one-time "What's new" notice is acknowledged to the daemon when dismissed.
    if matches!(state.modal, Modal::WhatsNew { .. }) {
        handle_whats_new_key(key, state, client_tx).await;
        return false;
    }

    // The image viewer owns its keys (Esc, q and v close it).
    if matches!(state.modal, Modal::ImageViewer(_)) {
        super::modals_image::handle_image_viewer_key(key, state);
        return false;
    }

    // The full-output pager owns Esc (cancel search first, then close).
    if matches!(state.modal, Modal::OutputPager(_)) {
        super::modals_pager::handle_pager_key(key, state);
        return false;
    }

    // Question modal and plan review card own Esc (dismiss keeps the prompt pending).
    if matches!(state.modal, Modal::Question(_) | Modal::PlanReview(_)) {
        super::modals_prompts::handle_prompt_modal_key(key, state, client_tx).await;
        return false;
    }

    // The cockpit views own their keys (including Esc, which first cancels an input).
    if matches!(state.modal, Modal::NeedsYou { .. } | Modal::Mission { .. }) {
        super::modals_cockpit::handle_cockpit_key(key, state, client_tx).await;
        return false;
    }
    if matches!(state.modal, Modal::ConfigIssues { .. }) {
        super::modals_config::handle_config_issues_key(key, state, client_tx).await;
        return false;
    }
    if matches!(state.modal, Modal::Maintenance { .. }) {
        super::modals_maintenance::handle_maintenance_key(key, state, client_tx).await;
        return false;
    }
    if matches!(
        state.modal,
        Modal::EndpointBot(_) | Modal::EndpointModels { .. }
    ) {
        super::modals_endpoint::handle_endpoint_key(key, state, client_tx).await;
        return false;
    }

    // Sub-views step back cleanly on Esc before closing the modal.
    if key.code == KeyCode::Esc {
        match &mut state.modal {
            Modal::Hosts { mode, .. } if !matches!(mode, HostsModalMode::Browse) => {
                *mode = HostsModalMode::Browse;
                return false;
            }
            Modal::Hub { mode, .. } if !matches!(mode, crate::app::HubModalMode::Browse) => {
                *mode = crate::app::HubModalMode::Browse;
                return false;
            }
            Modal::Memory {
                mode,
                query,
                selected,
                ..
            } => {
                if !matches!(mode, MemoryModalMode::Browse) {
                    *mode = MemoryModalMode::Browse;
                    return false;
                }
                if !query.is_empty() {
                    query.clear();
                    *selected = 0;
                    state.memory_recalled.clear();
                    return false;
                }
            }
            Modal::Rooms { mode, .. } if !matches!(mode, RoomsModalMode::Chat) => {
                *mode = RoomsModalMode::Chat;
                return false;
            }
            Modal::Library { mode, .. } if !matches!(mode, LibraryModalMode::Browse) => {
                *mode = LibraryModalMode::Browse;
                return false;
            }
            Modal::RecipeGallery { .. } => {
                state.modal = Modal::None;
                state.focus = Focus::Composer;
                return false;
            }
            Modal::Jobs { mode, .. } if !matches!(mode, JobsModalMode::Browse) => {
                *mode = JobsModalMode::Browse;
                return false;
            }
            Modal::CreateJob { .. } => {
                state.modal = Modal::Jobs {
                    selected: 0,
                    mode: JobsModalMode::Browse,
                };
                return false;
            }
            Modal::Kanban { mode, .. } => match mode {
                KanbanModalMode::Detail {
                    input_mode,
                    comment_input,
                    ..
                } if *input_mode != KanbanDetailInputMode::None => {
                    *input_mode = KanbanDetailInputMode::None;
                    comment_input.clear();
                    return false;
                }
                KanbanModalMode::Contract { task_id, .. } => {
                    let tid = *task_id;
                    *mode = KanbanModalMode::Detail {
                        task_id: tid,
                        comment_input: String::new(),
                        input_mode: KanbanDetailInputMode::None,
                        scroll: 0,
                    };
                    return false;
                }
                KanbanModalMode::RejectPlan {
                    back_to_plans: true,
                    ..
                } => {
                    *mode = KanbanModalMode::Plans { selected: 0 };
                    return false;
                }
                KanbanModalMode::Detail { .. }
                | KanbanModalMode::Plans { .. }
                | KanbanModalMode::RejectPlan { .. }
                | KanbanModalMode::Create { .. }
                | KanbanModalMode::PlanEpic { .. }
                | KanbanModalMode::BoardSettings { .. }
                | KanbanModalMode::EpicReport { .. }
                | KanbanModalMode::Edit { .. } => {
                    *mode = KanbanModalMode::Browse;
                    return false;
                }
                KanbanModalMode::Browse => {}
            },
            Modal::Knowledge {
                mode,
                query,
                selected,
                ..
            } => {
                if !matches!(mode, KnowledgeModalMode::Browse) {
                    *mode = KnowledgeModalMode::Browse;
                    return false;
                }
                if !query.is_empty() {
                    query.clear();
                    *selected = 0;
                    return false;
                }
            }
            Modal::Playbooks { mode, .. }
                if !matches!(mode, crate::app::PlaybookModalMode::Browse) =>
            {
                state.playbook_doc = None;
                *mode = crate::app::PlaybookModalMode::Browse;
                return false;
            }
            Modal::DiffView { typing_comment, .. } if *typing_comment => {
                *typing_comment = false;
                return false;
            }
            Modal::Hooks { mode, .. } if !matches!(mode, HooksModalMode::Browse) => {
                *mode = HooksModalMode::Browse;
                return false;
            }
            Modal::Evolution { creating, .. } if *creating => {
                *creating = false;
                return false;
            }
            _ => {}
        }
        state.modal = Modal::None;
        return false;
    }

    let modal_snapshot = state.modal.clone();
    match modal_snapshot {
        Modal::Onboarding { step, .. } => {
            if step == 0 {
                if matches!(key.code, KeyCode::Char('t' | 'T')) {
                    let next_name = state.theme.next_builtin_name();
                    state.theme = crate::theme::Theme::resolve(next_name);
                    state.status_banner = Some(format!("Theme: {next_name}"));
                } else if matches!(
                    key.code,
                    KeyCode::Enter | KeyCode::Right | KeyCode::Char(' ')
                ) && let Modal::Onboarding { step, .. } = &mut state.modal
                {
                    *step = 1;
                }
            } else {
                let bots_dir_fallback = state.default_bots_dir.clone();
                let engine_choices_len = state.onboarding_engine_choices().len().max(1);
                let mut should_submit = false;
                if let Modal::Onboarding {
                    name,
                    workspace,
                    workspace_custom,
                    engine_idx,
                    perm_idx,
                    field,
                    ..
                } = &mut state.modal
                {
                    match key.code {
                        KeyCode::Tab | KeyCode::Down => {
                            *field = (*field + 1) % 4;
                        }
                        KeyCode::BackTab | KeyCode::Up => {
                            *field = (*field + 3) % 4;
                        }
                        KeyCode::Left => match *field {
                            2 => {
                                *engine_idx =
                                    (*engine_idx + engine_choices_len - 1) % engine_choices_len;
                            }
                            3 => {
                                *perm_idx = (*perm_idx + ONBOARDING_PERMISSION_CHOICES.len() - 1)
                                    % ONBOARDING_PERMISSION_CHOICES.len();
                            }
                            _ => {}
                        },
                        KeyCode::Right => match *field {
                            2 => *engine_idx = (*engine_idx + 1) % engine_choices_len,
                            3 => *perm_idx = (*perm_idx + 1) % ONBOARDING_PERMISSION_CHOICES.len(),
                            _ => {}
                        },
                        KeyCode::Enter => {
                            should_submit = true;
                        }
                        KeyCode::Backspace => match *field {
                            0 => {
                                name.pop();
                                if !*workspace_custom {
                                    let folder = slugify_folder(name);
                                    *workspace = bots_dir_fallback
                                        .join(folder)
                                        .to_string_lossy()
                                        .into_owned();
                                }
                            }
                            1 => {
                                workspace.pop();
                                *workspace_custom = true;
                            }
                            _ => {}
                        },
                        KeyCode::Char(c) => match *field {
                            0 => {
                                name.push(c);
                                if !*workspace_custom {
                                    let folder = slugify_folder(name);
                                    *workspace = bots_dir_fallback
                                        .join(folder)
                                        .to_string_lossy()
                                        .into_owned();
                                }
                            }
                            1 => {
                                workspace.push(c);
                                *workspace_custom = true;
                            }
                            _ => {}
                        },
                        _ => {}
                    }
                }
                if should_submit {
                    let (choice, perm) = match &state.modal {
                        Modal::Onboarding {
                            engine_idx,
                            perm_idx,
                            ..
                        } => (
                            state.onboarding_engine_choices().get(*engine_idx).copied(),
                            ONBOARDING_PERMISSION_CHOICES.get(*perm_idx).copied(),
                        ),
                        _ => (None, None),
                    };
                    let readiness = choice.map(|c| (c, state.onboarding_readiness(c)));
                    if let Some((c, (r, fix))) = readiness
                        && r.blocks_creation()
                    {
                        // Never create a bot that cannot run: say why and how to fix it.
                        state.status_banner = hespa_proto::readiness_message(c.label(), r, fix);
                    } else if choice == Some(OnboardingEngine::Endpoint) {
                        // Base URL, key and model are asked in the endpoint form.
                        let (name, workspace) = match &state.modal {
                            Modal::Onboarding {
                                name,
                                workspace,
                                workspace_custom,
                                ..
                            } => (name.clone(), workspace_custom.then(|| workspace.clone())),
                            _ => (String::new(), None),
                        };
                        state.open_create_endpoint_bot(&name, workspace);
                        if let Modal::EndpointBot(form) = &mut state.modal {
                            form.onboarding = true;
                            form.perm_idx = perm
                                .and_then(|p| PERMISSION_CHOICES.iter().position(|c| *c == p))
                                .unwrap_or(0);
                            form.field = crate::app::endpoint_bots::FIELD_URL;
                        }
                    } else if let Some(spec) = state.build_create_bot_spec() {
                        let bot_name = spec.name.trim().to_owned();
                        if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::CreateBot { spec }).await;
                        } else {
                            create_demo_bot_from_spec(state, spec);
                        }
                        // Step 3: optional ready-made routines for the new bot.
                        super::modals_catalog::open_recipes(state, Some(bot_name), client_tx).await;
                    } else {
                        state.status_banner = Some("Name and workspace required".to_owned());
                    }
                }
            }
        }
        Modal::CreateBot {
            name,
            workspace,
            workspace_custom,
            ..
        } if key.code == KeyCode::Char('e') && key.modifiers.contains(KeyModifiers::CONTROL) => {
            // Switch to the OpenAI-compatible endpoint form, keeping name and workspace.
            let name = name.clone();
            let workspace = workspace_custom.then(|| workspace.clone());
            state.open_create_endpoint_bot(&name, workspace);
        }
        Modal::CreateBot { .. } => {
            let bots_dir_fallback = state.default_bots_dir.clone();
            let engine_choices = state.visible_engine_choices(None);
            let engine_choices_len = engine_choices.len().max(1);
            let selected_engine = match &state.modal {
                Modal::CreateBot { engine_idx, .. } => engine_choices
                    .get(*engine_idx)
                    .copied()
                    .unwrap_or(EngineKind::ClaudeCode),
                _ => EngineKind::ClaudeCode,
            };
            let model_len = state.models_for_engine(selected_engine).len().max(1);
            // The ACP agent field (6) only exists for the `ACP agent` engine.
            let field_count = if selected_engine == EngineKind::Acp {
                7
            } else {
                6
            };
            let acp_prev = match &state.modal {
                Modal::CreateBot { acp_agent, .. } => state.cycle_acp_agent(acp_agent, -1),
                _ => String::new(),
            };
            let acp_next = match &state.modal {
                Modal::CreateBot { acp_agent, .. } => state.cycle_acp_agent(acp_agent, 1),
                _ => String::new(),
            };
            let mut should_submit = false;
            if let Modal::CreateBot {
                name,
                workspace,
                workspace_custom,
                engine_idx,
                persona,
                model_idx,
                perm_idx,
                acp_agent,
                field,
            } = &mut state.modal
            {
                *field = (*field).min(field_count - 1);
                match key.code {
                    KeyCode::Tab | KeyCode::Down => {
                        *field = (*field + 1) % field_count;
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        *field = (*field + field_count - 1) % field_count;
                    }
                    KeyCode::Left => match *field {
                        2 => {
                            *engine_idx =
                                (*engine_idx + engine_choices_len - 1) % engine_choices_len;
                            *model_idx = 0;
                        }
                        4 => {
                            let cur = (*model_idx).min(model_len - 1);
                            *model_idx = (cur + model_len - 1) % model_len;
                        }
                        5 => {
                            *perm_idx = (*perm_idx + PERMISSION_CHOICES.len() - 1)
                                % PERMISSION_CHOICES.len();
                        }
                        6 => *acp_agent = acp_prev,
                        _ => {}
                    },
                    KeyCode::Right => match *field {
                        2 => {
                            *engine_idx = (*engine_idx + 1) % engine_choices_len;
                            *model_idx = 0;
                        }
                        4 => {
                            let cur = (*model_idx).min(model_len - 1);
                            *model_idx = (cur + 1) % model_len;
                        }
                        5 => *perm_idx = (*perm_idx + 1) % PERMISSION_CHOICES.len(),
                        6 => *acp_agent = acp_next,
                        _ => {}
                    },
                    KeyCode::Enter => {
                        should_submit = true;
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            name.pop();
                            if !*workspace_custom {
                                let folder = slugify_folder(name);
                                *workspace = bots_dir_fallback
                                    .join(folder)
                                    .to_string_lossy()
                                    .into_owned();
                            }
                        }
                        1 => {
                            workspace.pop();
                            *workspace_custom = true;
                        }
                        3 => {
                            persona.pop();
                        }
                        6 => {
                            acp_agent.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) => match *field {
                        0 => {
                            name.push(c);
                            if !*workspace_custom {
                                let folder = slugify_folder(name);
                                *workspace = bots_dir_fallback
                                    .join(folder)
                                    .to_string_lossy()
                                    .into_owned();
                            }
                        }
                        1 => {
                            workspace.push(c);
                            *workspace_custom = true;
                        }
                        3 => persona.push(c),
                        6 => acp_agent.push(c),
                        _ => {}
                    },
                    _ => {}
                }
            }
            let acp_agent = match &state.modal {
                Modal::CreateBot { acp_agent, .. } => acp_agent.clone(),
                _ => String::new(),
            };
            let readiness = state.engine_readiness(selected_engine, &acp_agent);
            if should_submit && readiness.blocks_creation() {
                // Never create a bot that cannot run: say why and how to fix it.
                state.status_banner = hespa_proto::readiness_message(
                    selected_engine.display_name(),
                    readiness,
                    selected_engine.fix_command(readiness),
                );
            } else if should_submit {
                if let Some(spec) = state.build_create_bot_spec() {
                    if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::CreateBot { spec }).await;
                    } else if state.demo_mode {
                        create_demo_bot_from_spec(state, spec);
                    }
                    state.modal = Modal::None;
                } else if selected_engine == EngineKind::Acp {
                    state.status_banner = Some(ACP_AGENT_REQUIRED.to_owned());
                } else {
                    state.status_banner = Some("Name and workspace required".to_owned());
                }
            }
        }
        Modal::EditBot { .. } => {
            let (engine_choices_len, model_len, selected_engine) = match &state.modal {
                Modal::EditBot {
                    original_engine,
                    engine_idx,
                    original_model,
                    ..
                } => {
                    let choices = state.visible_engine_choices(Some(*original_engine));
                    let selected_engine = choices
                        .get(*engine_idx)
                        .copied()
                        .unwrap_or(*original_engine);
                    let mlen = state
                        .models_for_edit_bot(
                            selected_engine,
                            *original_engine,
                            original_model.as_deref(),
                        )
                        .len()
                        .max(1);
                    (choices.len().max(1), mlen, selected_engine)
                }
                _ => (1, 1, EngineKind::ClaudeCode),
            };
            let is_acp = selected_engine == EngineKind::Acp;
            let is_agy = selected_engine == EngineKind::Antigravity;
            // Field 7 is the ACP agent for the `ACP agent` engine and the profile setting
            // for Antigravity; other engines have no field 7.
            let field_count = if is_acp || is_agy { 8 } else { 7 };
            let profile_len = PROFILE_CHOICES.len();
            let (acp_prev, acp_next) = match &state.modal {
                Modal::EditBot { acp_agent, .. } => (
                    state.cycle_acp_agent(acp_agent, -1),
                    state.cycle_acp_agent(acp_agent, 1),
                ),
                _ => (String::new(), String::new()),
            };
            let mut should_submit = false;
            if let Modal::EditBot {
                engine_idx,
                persona,
                model_idx,
                model_touched,
                effort_idx,
                perm_idx,
                sandbox_idx,
                sandbox_network_none,
                acp_agent,
                profile_idx,
                field,
                ..
            } = &mut state.modal
            {
                *field = (*field).min(field_count - 1);
                match key.code {
                    KeyCode::Tab | KeyCode::Down => {
                        *field = (*field + 1) % field_count;
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        *field = (*field + field_count - 1) % field_count;
                    }
                    KeyCode::Left => match *field {
                        0 => {
                            *engine_idx =
                                (*engine_idx + engine_choices_len - 1) % engine_choices_len;
                            *model_idx = 0;
                            *model_touched = true;
                        }
                        2 => {
                            let cur = (*model_idx).min(model_len - 1);
                            *model_idx = (cur + model_len - 1) % model_len;
                            *model_touched = true;
                        }
                        3 => {
                            *effort_idx = (*effort_idx + ReasoningEffort::ALL.len() - 1)
                                % ReasoningEffort::ALL.len();
                        }
                        4 => {
                            *perm_idx = (*perm_idx + PERMISSION_CHOICES.len() - 1)
                                % PERMISSION_CHOICES.len();
                        }
                        5 => {
                            *sandbox_idx = (*sandbox_idx + SANDBOX_MODE_CHOICES.len() - 1)
                                % SANDBOX_MODE_CHOICES.len();
                        }
                        6 => {
                            *sandbox_network_none = !*sandbox_network_none;
                        }
                        7 if is_agy => {
                            *profile_idx = (*profile_idx + profile_len - 1) % profile_len
                        }
                        7 => *acp_agent = acp_prev,
                        _ => {}
                    },
                    KeyCode::Right => match *field {
                        0 => {
                            *engine_idx = (*engine_idx + 1) % engine_choices_len;
                            *model_idx = 0;
                            *model_touched = true;
                        }
                        2 => {
                            let cur = (*model_idx).min(model_len - 1);
                            *model_idx = (cur + 1) % model_len;
                            *model_touched = true;
                        }
                        3 => *effort_idx = (*effort_idx + 1) % ReasoningEffort::ALL.len(),
                        4 => *perm_idx = (*perm_idx + 1) % PERMISSION_CHOICES.len(),
                        5 => *sandbox_idx = (*sandbox_idx + 1) % SANDBOX_MODE_CHOICES.len(),
                        6 => *sandbox_network_none = !*sandbox_network_none,
                        7 if is_agy => *profile_idx = (*profile_idx + 1) % profile_len,
                        7 => *acp_agent = acp_next,
                        _ => {}
                    },
                    KeyCode::Char(' ') if *field == 6 => {
                        *sandbox_network_none = !*sandbox_network_none;
                    }
                    KeyCode::Enter => {
                        should_submit = true;
                    }
                    KeyCode::Backspace if *field == 1 => {
                        persona.pop();
                    }
                    KeyCode::Char(c) if *field == 1 => {
                        persona.push(c);
                    }
                    KeyCode::Backspace if *field == 7 && is_acp => {
                        acp_agent.pop();
                    }
                    KeyCode::Char(c) if *field == 7 && is_acp => {
                        acp_agent.push(c);
                    }
                    _ => {}
                }
            }
            if should_submit && is_acp && state.build_update_bot_spec().is_none() {
                state.status_banner = Some(ACP_AGENT_REQUIRED.to_owned());
            } else if should_submit {
                let sandbox_cfg = state.build_edit_bot_sandbox_config();
                if let Some((bot_id, spec)) = state.build_update_bot_spec() {
                    if let Some(cfg) = sandbox_cfg.clone() {
                        if cfg.mode == SandboxMode::Off {
                            state.bot_sandboxes.remove(&bot_id);
                        } else {
                            state.bot_sandboxes.insert(bot_id, cfg);
                        }
                    }
                    if state.demo_mode {
                        let mut persona_changed = false;
                        if let Some(bot) = state.bots.iter_mut().find(|b| b.id == bot_id) {
                            if let Some(eng) = spec.engine {
                                bot.engine = eng;
                            }
                            if let Some(p) = spec.persona {
                                persona_changed = p != bot.persona;
                                bot.persona = p;
                            }
                            if let Some(m) = spec.model {
                                bot.model = m;
                            }
                            if let Some(eff) = spec.effort {
                                bot.effort = eff;
                            }
                            if let Some(perm) = spec.permissions {
                                bot.permissions = perm;
                            }
                            if bot.engine == EngineKind::Acp {
                                bot.acp = spec.acp;
                            }
                            if let Some(profile) = spec.isolated_profile {
                                bot.isolated_profile = profile;
                            }
                        }
                        state.status_banner = Some(if persona_changed {
                            format!(
                                "Bot updated · {}",
                                hespa_proto::PERSONA_NEXT_CONVERSATION_NOTE
                            )
                        } else {
                            "Bot updated".to_owned()
                        });
                    } else if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::UpdateBot { bot_id, spec }).await;
                        if let Some(cfg) = sandbox_cfg {
                            let _ = tx
                                .send(ClientFrame::SetBotSandbox {
                                    bot_id: cfg.bot_id,
                                    mode: cfg.mode,
                                    image: cfg.image,
                                    network_none: cfg.network_none,
                                })
                                .await;
                        }
                    }
                }
                state.modal = Modal::None;
            }
        }
        Modal::ModelPicker { .. } => {
            let active_engine = state
                .active_bot()
                .map_or(EngineKind::ClaudeCode, |b| b.engine);
            let choices = state.models_for_engine(active_engine);
            let mut apply_choice: Option<Option<String>> = None;
            let mut custom_submit: Option<String> = None;
            if let Modal::ModelPicker { selected, custom } = &mut state.modal {
                match key.code {
                    KeyCode::Up => {
                        *selected = selected.saturating_sub(1);
                        custom.clear();
                    }
                    KeyCode::Down => {
                        if *selected + 1 < choices.len() {
                            *selected += 1;
                        }
                        custom.clear();
                    }
                    KeyCode::Backspace => {
                        custom.pop();
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        custom.push(c);
                    }
                    KeyCode::Enter => {
                        if !custom.trim().is_empty() {
                            custom_submit = Some(custom.clone());
                        } else {
                            let chosen = choices.get(*selected).and_then(|(_, m)| m.clone());
                            apply_choice = Some(chosen);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(raw) = custom_submit {
                apply_choice = Some(state.resolve_model_arg(active_engine, &raw));
            }
            if let Some(chosen) = apply_choice {
                state.modal = Modal::None;
                apply_bot_model(chosen, state, client_tx).await;
            }
        }
        Modal::EffortPicker { .. } => {
            let mut apply_choice: Option<ReasoningEffort> = None;
            if let Modal::EffortPicker { selected } = &mut state.modal {
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        *selected = selected.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if *selected + 1 < ReasoningEffort::ALL.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Enter => {
                        let chosen = ReasoningEffort::ALL
                            .get(*selected)
                            .copied()
                            .unwrap_or(ReasoningEffort::Default);
                        apply_choice = Some(chosen);
                    }
                    _ => {}
                }
            }
            if let Some(chosen) = apply_choice {
                state.modal = Modal::None;
                apply_bot_effort(chosen, state, client_tx).await;
            }
        }
        Modal::ModePicker { .. } => {
            let mut apply_choice: Option<PermissionMode> = None;
            if let Modal::ModePicker { selected } = &mut state.modal {
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        *selected = selected.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if *selected + 1 < MODE_PICKER_CHOICES.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Enter => {
                        let chosen = MODE_PICKER_CHOICES
                            .get(*selected)
                            .copied()
                            .unwrap_or(PermissionMode::BypassPermissions);
                        apply_choice = Some(chosen);
                    }
                    _ => {}
                }
            }
            if let Some(chosen) = apply_choice {
                state.modal = Modal::None;
                apply_bot_mode(chosen, state, client_tx).await;
            }
        }
        Modal::CreateThread { .. } => {
            if let Modal::CreateThread { title, worktree } = &mut state.modal {
                match key.code {
                    KeyCode::Tab => {
                        *worktree = !*worktree;
                    }
                    KeyCode::Enter => {
                        let trimmed = title.trim().to_owned();
                        let wt = *worktree;
                        state.modal = Modal::None;
                        if !trimmed.is_empty() {
                            create_thread_now(trimmed, wt, state, client_tx).await;
                        }
                    }
                    KeyCode::Backspace => {
                        title.pop();
                    }
                    KeyCode::Char(c) => title.push(c),
                    _ => {}
                }
            }
        }
        Modal::ForkSession { .. } => {
            if let Modal::ForkSession { title } = &mut state.modal {
                match key.code {
                    KeyCode::Enter => {
                        let trimmed = title.trim().to_owned();
                        state.modal = Modal::None;
                        if !trimmed.is_empty() {
                            fork_session_now(trimmed, state, client_tx).await;
                        }
                    }
                    KeyCode::Backspace => {
                        title.pop();
                    }
                    KeyCode::Char(c) => title.push(c),
                    _ => {}
                }
            }
        }
        Modal::MessageActions { seq, selected } => {
            let actions = state.message_actions_for(seq);
            let clamped = selected.min(actions.len().saturating_sub(1));
            let shortcut = match key.code {
                KeyCode::Char(c) => actions.iter().copied().find(|a| a.key() == c),
                _ => None,
            };
            if let Some(action) = shortcut {
                run_message_action(action, seq, state, client_tx).await;
                return false;
            }
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::MessageActions {
                        seq,
                        selected: clamped.saturating_sub(1),
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    state.modal = Modal::MessageActions {
                        seq,
                        selected: (clamped + 1).min(actions.len().saturating_sub(1)),
                    };
                }
                KeyCode::Left
                | KeyCode::Right
                | KeyCode::Char('[')
                | KeyCode::Char(']')
                | KeyCode::Char('h')
                | KeyCode::Char('l') => {
                    let forward = matches!(
                        key.code,
                        KeyCode::Right | KeyCode::Char(']') | KeyCode::Char('l')
                    );
                    if let Some(next) = state.adjacent_chat_message(seq, forward) {
                        if let Some(sid) = state.selected_session_id {
                            state.request_chat_jump(sid, next.seq);
                        }
                        state.modal = Modal::MessageActions {
                            seq: next.seq,
                            selected: 0,
                        };
                    }
                }
                KeyCode::Enter => {
                    if let Some(&action) = actions.get(clamped) {
                        run_message_action(action, seq, state, client_tx).await;
                    }
                }
                _ => {}
            }
        }
        Modal::RenameSession { .. } => {
            if let Modal::RenameSession { session_id, title } = &mut state.modal {
                match key.code {
                    KeyCode::Enter => {
                        let sid = *session_id;
                        let trimmed = title.trim().to_owned();
                        state.modal = Modal::None;
                        if !trimmed.is_empty() {
                            rename_session_now(sid, trimmed, state, client_tx).await;
                        }
                    }
                    KeyCode::Backspace => {
                        title.pop();
                    }
                    KeyCode::Char(c) => title.push(c),
                    _ => {}
                }
            }
        }
        Modal::ConfirmDeleteSession { session_id, .. } => match key.code {
            KeyCode::Char('y' | 'Y') => {
                state.modal = Modal::None;
                delete_session_now(session_id, state, client_tx).await;
            }
            _ => {
                state.modal = Modal::None;
            }
        },
        Modal::Search { selected, .. } => {
            let hit = (key.code == KeyCode::Enter)
                .then(|| state.search_hits.get(selected).cloned())
                .flatten();
            if let Some(hit) = hit {
                open_search_hit(hit, state, client_tx).await;
            } else if let Modal::Search { query, selected } = &mut state.modal {
                match key.code {
                    KeyCode::Up => *selected = selected.saturating_sub(1),
                    KeyCode::Down => {
                        if *selected + 1 < state.search_hits.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Enter => {
                        let q = query.trim().to_owned();
                        if !q.is_empty() {
                            if state.demo_mode {
                                state.run_demo_search(&q);
                            } else if let Some(tx) = client_tx {
                                let _ = tx
                                    .send(ClientFrame::SearchHistory {
                                        query: q,
                                        bot_id: None,
                                        limit: 20,
                                    })
                                    .await;
                            }
                        }
                    }
                    KeyCode::Backspace => {
                        query.pop();
                        state.search_hits.clear();
                    }
                    KeyCode::Char(c) => {
                        query.push(c);
                        state.search_hits.clear();
                    }
                    _ => {}
                }
            }
        }
        Modal::ConfirmDeleteBot { bot_id, .. } => match key.code {
            KeyCode::Char('y' | 'Y') => {
                if state.demo_mode {
                    state.bots.retain(|b| b.id != bot_id);
                    state.sessions_by_bot.remove(&bot_id);
                    state.status_banner = Some("Bot deleted".to_owned());
                } else if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::DeleteBot { bot_id }).await;
                }
                state.modal = Modal::None;
            }
            _ => {
                state.modal = Modal::None;
            }
        },
        Modal::CommandPalette { .. } => {
            let mut action_to_run: Option<CommandAction> = None;
            if let Modal::CommandPalette { query, selected } = &mut state.modal {
                let matches = fuzzy_filter_commands(query);
                let left_count = if query.trim().is_empty() {
                    matches
                        .iter()
                        .filter(|c| {
                            matches!(c.category, MenuCategory::Workspace | MenuCategory::Network)
                        })
                        .count()
                } else {
                    0
                };
                match key.code {
                    KeyCode::Up => *selected = selected.saturating_sub(1),
                    KeyCode::Down => {
                        if *selected + 1 < matches.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Right
                        if query.trim().is_empty()
                            && left_count > 0
                            && left_count < matches.len() =>
                    {
                        if *selected < left_count {
                            let offset = *selected;
                            *selected = (left_count + offset).min(matches.len() - 1);
                        }
                    }
                    KeyCode::Left if query.trim().is_empty() && left_count > 0 => {
                        if *selected >= left_count {
                            let offset = *selected - left_count;
                            *selected = offset.min(left_count - 1);
                        }
                    }
                    KeyCode::Enter => {
                        if let Some(cmd) = matches.get(*selected) {
                            action_to_run = Some(cmd.action);
                        }
                    }
                    KeyCode::Backspace => {
                        query.pop();
                        *selected = 0;
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        query.push(c);
                        *selected = 0;
                    }
                    _ => {}
                }
            }
            if let Some(action) = action_to_run {
                state.modal = Modal::None;
                return execute_command_action(action, state, client_tx).await;
            }
        }
        Modal::BotSwitcher { .. } => {
            let mut chosen: Option<(usize, Option<uuid::Uuid>)> = None;
            let mut open_new_bot = false;
            let q_snap = match &state.modal {
                Modal::BotSwitcher { query, .. } => query.clone(),
                _ => String::new(),
            };
            let items = state.filtered_bot_switcher_items(&q_snap);
            if let Modal::BotSwitcher { query, selected } = &mut state.modal {
                match key.code {
                    KeyCode::Up => *selected = selected.saturating_sub(1),
                    KeyCode::Down => {
                        if *selected + 1 < items.len() {
                            *selected += 1;
                        }
                    }
                    KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        open_new_bot = true;
                    }
                    KeyCode::Enter => {
                        let clamped = (*selected).min(items.len().saturating_sub(1));
                        if let Some(item) = items.get(clamped) {
                            chosen = Some((item.bot_idx, item.session_id));
                        }
                    }
                    KeyCode::Backspace => {
                        query.pop();
                        *selected = 0;
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        query.push(c);
                        *selected = 0;
                    }
                    _ => {}
                }
            }
            if open_new_bot {
                state.open_create_bot_modal();
                state.trigger_modal_scrim();
            } else if let Some((bot_idx, maybe_sid)) = chosen {
                state.modal = Modal::None;
                let prev_sid = if state.active_remote.is_none() {
                    state.selected_session_id
                } else {
                    None
                };
                if state.selected_bot_idx != bot_idx || state.active_remote.is_some() {
                    select_bot_by_idx(bot_idx, state, client_tx).await;
                }
                if let Some(sid) = maybe_sid
                    && state.selected_session_id != Some(sid)
                {
                    let current_sid = state.selected_session_id.or(prev_sid);
                    state.selected_session_id = Some(sid);
                    state.scroll_offset = 0;
                    unsubscribe_if_leaving(current_sid, Some(sid), client_tx).await;
                    if let Some(tx) = client_tx {
                        let after_seq = state.last_seq_for_session(sid);
                        let _ = tx
                            .send(ClientFrame::Subscribe {
                                session_id: sid,
                                after_seq,
                                tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                            })
                            .await;
                        let _ = tx.send(ClientFrame::MarkRead { session_id: sid }).await;
                    }
                }
                state.focus = Focus::Composer;
            }
        }
        Modal::Updates { .. } => {
            handle_updates_modal_key(key, state, client_tx).await;
        }
        Modal::Devices { .. } => {
            super::modals_devices::handle_devices_modal_key(key, state, client_tx).await;
        }
        Modal::Channels { .. } => {
            super::modals_channels::handle_channels_modal_key(key, state, client_tx).await;
        }
        Modal::Identities { .. } => {
            super::modals_identity::handle_identities_modal_key(key, state, client_tx).await;
        }
        Modal::Hub { .. } => {
            super::modals_hub::handle_hub_modal_key(key, state, client_tx).await;
        }
        Modal::RecipeGallery { .. } => {
            super::modals_catalog::handle_recipe_gallery_key(key, state, client_tx).await;
        }
        Modal::Help => {
            if matches!(
                key.code,
                KeyCode::F(1) | KeyCode::Enter | KeyCode::Char('q')
            ) {
                state.modal = Modal::None;
            }
        }
        Modal::Kanban { .. } | Modal::Hooks { .. } => {
            handle_v04_modal_key(modal_snapshot, key, state, client_tx).await;
        }
        Modal::Playbooks {
            tab,
            selected_row,
            scroll,
            mode,
        } => {
            handle_playbooks_modal_key(tab, selected_row, scroll, mode, key, state, client_tx)
                .await;
        }
        Modal::Evolution { .. } => {
            handle_evolution_modal_key(key, state, client_tx).await;
        }
        Modal::Tasks { selected } => handle_tasks_modal_key(selected, key, state),
        Modal::None => {}
        other => {
            handle_v03_modal_key(other, key, state, client_tx).await;
        }
    }

    false
}

/// `/tasks` Background Tasks modal: `↑/↓` select, `Enter` expands the subagent card in chat.
fn handle_tasks_modal_key(selected: usize, key: KeyEvent, state: &mut AppState) {
    let len = state.tasks_modal_row_count();
    let clamped = selected.min(len.saturating_sub(1));
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            state.modal = Modal::Tasks {
                selected: clamped.saturating_sub(1),
            };
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.modal = Modal::Tasks {
                selected: (clamped + 1).min(len.saturating_sub(1)),
            };
        }
        KeyCode::Enter => {
            let target = state.active_session_id().and_then(|sid| {
                let overview = state.task_overview(sid);
                let running = overview
                    .running
                    .iter()
                    .map(|t| (t.tool_use_id.clone(), t.description.clone()));
                let finished = overview
                    .finished
                    .iter()
                    .map(|t| (t.tool_use_id.clone(), t.description.clone()));
                running.chain(finished).nth(clamped)
            });
            state.modal = Modal::None;
            if let Some((Some(tool_use_id), description)) = target
                && state.has_agent_tool_call(&tool_use_id)
            {
                if !state.is_tool_expanded(&tool_use_id) {
                    state.toggle_tool_card(&tool_use_id);
                }
                state.status_banner = Some(format!("Expanded subagent · {description}"));
            }
        }
        KeyCode::Char('q') => {
            state.modal = Modal::None;
        }
        _ => {}
    }
}

/// Opens a search hit: selects its bot and session, subscribes, and jumps to the
/// message (`seq`) with a brief highlight once the session's events are loaded.
pub(super) async fn open_search_hit(
    hit: hespa_proto::SearchHit,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    open_session_at(hit.bot_id, hit.session_id, hit.seq, state, client_tx).await;
}

/// Selects `target_bot` / `target_sid`, subscribes, and jumps to event `seq` with a brief
/// highlight once the session's events are loaded (search hits, memory fact sources,
/// message actions).
pub(super) async fn open_session_at(
    target_bot: Uuid,
    target_sid: Uuid,
    seq: i64,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let prev_sid = if state.active_remote.is_none() {
        state.selected_session_id
    } else {
        None
    };
    state.active_remote = None;
    state.pending_remote_connect = None;
    if let Some(pos) = state.bots.iter().position(|b| b.id == target_bot) {
        state.selected_bot_idx = pos;
    }
    state.selected_session_id = Some(target_sid);
    state.reveal_session_in_sidebar(target_bot, target_sid);
    state.scroll_offset = 0;
    state.modal = Modal::None;
    state.request_chat_jump(target_sid, seq);
    unsubscribe_if_leaving(prev_sid, Some(target_sid), client_tx).await;
    if let Some(tx) = client_tx {
        let after_seq = state.last_seq_for_session(target_sid);
        let _ = tx
            .send(ClientFrame::Subscribe {
                session_id: target_sid,
                after_seq,
                tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
            })
            .await;
    }
}
