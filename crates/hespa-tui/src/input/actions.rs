//! High-level TUI actions: modal openers, slash command dispatch, bot mutations,
//! permission decisions, clipboard helpers, and demo-mode simulations.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::process::{Command, Stdio};

use hespa_proto::{
    Attachment, Bot, BotSandboxConfig, ClientFrame, CreateBotSpec, CreateLibraryItemSpec,
    EngineKind, EpistemicState, EventPayload, GoalActionKind, GoalStatus, InboxMode, LibraryItem,
    LoopActionKind, LoopStatus, MemoryFact, PermissionBehavior, PermissionMode, ReasoningEffort,
    RememberFactSpec, SandboxMode, Session, SessionEvent, SessionGoal, SessionKind, SessionLoop,
    SessionStatus, UpdateBotSpec, WorktreeActionKind,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::modals_cockpit::{open_mission, open_needs_you};
use crate::app::{
    AppState, BtwOverlay, ClipboardPayload, CommandAction, EmptyChatAction, Focus, HooksModalMode,
    HostsModalMode, JobsModalMode, KanbanModalMode, KnowledgeModalMode, LibraryModalMode,
    MemoryModalMode, Modal, ParsedGoalCommand, ParsedLoopCommand, RoomsModalMode, SidebarEntry,
    SlashCommand, TopNavTab, decision_banner, next_permission_mode, parse_effort_arg,
    parse_goal_command, parse_handoff_command, parse_loop_command, parse_permission_mode_arg,
    parse_remember_arg, parse_save_command, read_system_clipboard,
};

pub(super) fn open_menu(state: &mut AppState) {
    state.modal = Modal::CommandPalette {
        query: String::new(),
        selected: 0,
    };
}

pub(super) fn open_create_thread_modal(state: &mut AppState, worktree: bool) {
    if state.active_bot().is_some() {
        state.modal = Modal::CreateThread {
            title: String::new(),
            worktree,
        };
    } else {
        state.status_banner = Some("Select a bot first".to_owned());
    }
}

pub(super) fn open_fork_modal(state: &mut AppState) {
    if state.selected_session_id.is_some() {
        state.modal = Modal::ForkSession {
            title: String::new(),
        };
    } else {
        state.status_banner = Some("Select a session first".to_owned());
    }
}

pub(super) fn open_search_modal(state: &mut AppState) {
    state.search_hits.clear();
    state.modal = Modal::Search {
        query: String::new(),
        selected: 0,
    };
}

pub(super) fn toggle_sidebar(state: &mut AppState) {
    state.sidebar_visible = !state.sidebar_visible;
    if !state.sidebar_visible && state.focus == Focus::Sidebar {
        state.focus = Focus::Composer;
    }
    state.status_banner = Some(if state.sidebar_visible {
        "Sidebar shown".to_owned()
    } else {
        "Sidebar hidden".to_owned()
    });
}

pub(super) async fn open_postfach(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Postfach { selected: 0 };
    if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::ListPostfach { unread_only: false })
            .await;
        let _ = tx.send(ClientFrame::ListProposals).await;
        let _ = tx.send(ClientFrame::ListPairingCodes).await;
    }
}

/// `/pairing`: opens the Inbox (pending channel DM pairing requests are listed first).
pub(super) async fn open_pairing_requests(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    open_postfach(state, client_tx).await;
    let count = state.pairing_codes.len();
    state.status_banner = Some(if count == 0 {
        "No pending channel pairing requests".to_owned()
    } else if count == 1 {
        "1 pending pairing request — press a approve / r reject".to_owned()
    } else {
        format!("{count} pending pairing requests — press a approve / r reject")
    });
}

pub(super) async fn open_jobs(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    let first_job_id = state.active_bot_jobs().first().map(|j| j.id);
    state.modal = Modal::Jobs {
        selected: 0,
        mode: JobsModalMode::Browse,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListJobs { bot_id: None }).await;
        let _ = tx
            .send(ClientFrame::ListJobRuns {
                job_id: first_job_id,
                limit: 20,
            })
            .await;
    }
}

/// `/remind <when> | <text>` creates a one-shot reminder right away; `/remind [text]`
/// opens the routine form prefilled for a reminder.
pub(super) async fn remind(
    arg: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some((when, text)) = crate::app::parse_remind_arg(arg) else {
        state.modal = state.open_remind_modal(arg);
        state.status_banner =
            Some("Reminder: set When (+2h, tomorrow 09:00, fri 18:00) and press Enter".to_owned());
        return;
    };
    let Some(spec) = state.build_reminder_spec(&when, &text) else {
        state.status_banner =
            Some("Usage: /remind <when> | <text>  (needs an active bot)".to_owned());
        return;
    };
    let name = spec.name.clone();
    if state.demo_mode {
        state.add_demo_job(spec);
        state.status_banner = Some(format!("Reminder `{name}` scheduled for {when}"));
    } else if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::CreateJob { spec }).await;
        state.status_banner = Some(format!("Scheduling reminder `{name}` ({when})…"));
    }
}

pub(super) async fn open_hosts(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Hosts {
        selected: 0,
        mode: HostsModalMode::Browse,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListHosts).await;
        let _ = tx.send(ClientFrame::ListRemoteBots).await;
    }
}

pub(super) async fn open_knowledge(
    query: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let mode = if query.trim().is_empty() {
        KnowledgeModalMode::Browse
    } else {
        KnowledgeModalMode::Filter
    };
    state.modal = Modal::Knowledge {
        query: query.clone(),
        selected: 0,
        scroll: 0,
        mode,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListKnowledge).await;
        if !query.is_empty() {
            let _ = tx.send(ClientFrame::SearchKnowledge { query }).await;
        }
    }
}

pub(super) async fn open_quota(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Quota;
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::GetQuotaStats).await;
    }
}

pub(super) async fn open_memory(
    query: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let trimmed = query.trim().to_owned();
    // `/memory review` and `/memory export [md|json]` are maintenance subcommands.
    let lower = trimmed.to_ascii_lowercase();
    let mut words = lower.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("review"), None, None) => {
            Box::pin(open_memory(String::new(), state, client_tx)).await;
            if state.demo_mode || client_tx.is_none() {
                state.memory_review = Some(state.demo_memory_review());
            } else if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::ReviewMemory { bot_id: None }).await;
            }
            if let Modal::Memory { mode, .. } = &mut state.modal {
                *mode = MemoryModalMode::Review { selected: 0 };
            }
            return;
        }
        (Some("export"), format, None) => {
            let format = match format {
                Some("json") => Some(hespa_proto::MemoryExportFormat::Json),
                None | Some("md" | "markdown") => Some(hespa_proto::MemoryExportFormat::Markdown),
                _ => None,
            };
            if let Some(format) = format {
                if state.demo_mode || client_tx.is_none() {
                    let export = state.demo_memory_export(format);
                    state.status_banner = Some(format!(
                        "Demo: would export {} facts to {}",
                        export.fact_count, export.filename
                    ));
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::ExportMemory {
                            bot_id: None,
                            include_invalidated: true,
                            format,
                        })
                        .await;
                    state.status_banner = Some("Exporting memory…".to_owned());
                }
                return;
            }
        }
        _ => {}
    }
    let mode = if trimmed.is_empty() {
        MemoryModalMode::Browse
    } else {
        MemoryModalMode::Filter
    };
    state.memory_recalled.clear();
    state.modal = Modal::Memory {
        query: trimmed.clone(),
        selected: 0,
        include_invalidated: false,
        mode,
    };
    if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::ListMemory {
                bot_id: None,
                include_invalidated: false,
                limit: 50,
            })
            .await;
        let _ = tx.send(ClientFrame::GetAutoConfirm).await;
        if !trimmed.is_empty() {
            let _ = tx
                .send(ClientFrame::RecallMemory {
                    query: trimmed,
                    bot_id: None,
                    as_of: None,
                    limit: 20,
                })
                .await;
        }
    } else if !trimmed.is_empty() {
        state.run_demo_memory_recall(&trimmed);
    }
}

pub(super) async fn open_rooms(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.room_scroll = 0;
    state.modal = Modal::Rooms {
        selected: 0,
        input: String::new(),
        mode: RoomsModalMode::Chat,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListRooms).await;
        if let Some(room) = state.rooms.first() {
            let _ = tx
                .send(ClientFrame::ListRoomMessages { room_id: room.id })
                .await;
        }
    }
}

pub(super) async fn open_audit(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Audit { selected: 0 };
    if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::ListAudit {
                bot_id: None,
                kind: None,
                limit: 100,
            })
            .await;
    }
}

pub(super) async fn open_checkpoints(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(session_id) = state.selected_session_id else {
        state.status_banner = Some("Select a session first".to_owned());
        return;
    };
    state.modal = Modal::Checkpoints { selected: 0 };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListCheckpoints { session_id }).await;
    }
}

/// Undoes the last checkpoint restore of the selected session (its pre-rewind snapshot;
/// the workspace's newest one when this TUI did not run the restore).
pub(super) async fn undo_last_rewind(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(session_id) = state.selected_session_id else {
        state.status_banner = Some("Select a session first".to_owned());
        return;
    };
    let backup_ref = state
        .last_rewind_undo
        .as_ref()
        .filter(|(sid, _)| *sid == session_id)
        .map(|(_, r)| r.clone());
    if state.demo_mode {
        state.last_rewind_undo = None;
        state.status_banner =
            Some("Undid the restore: the workspace is back to its pre-rewind state".to_owned());
        state.modal = Modal::None;
        return;
    }
    if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::UndoRewind {
                session_id,
                backup_ref,
            })
            .await;
        state.status_banner = Some("Undoing the last restore…".to_owned());
        state.modal = Modal::None;
    }
}

pub(super) async fn open_library(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Browse,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListLibrary).await;
        let _ = tx.send(ClientFrame::ListLibraryMeta).await;
        if let Some(bot) = state.active_bot() {
            let _ = tx
                .send(ClientFrame::ListBotLibrary { bot_id: bot.id })
                .await;
        }
    }
}

pub(super) async fn open_kanban(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListKanban { board: None }).await;
        let _ = tx.send(ClientFrame::ListKanbanContracts).await;
        let _ = tx.send(ClientFrame::ListKanbanPlans).await;
    }
}

pub(super) async fn open_hooks(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Hooks {
        selected: 0,
        mode: HooksModalMode::Browse,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListHooks).await;
    }
}

pub(super) async fn open_playbooks(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Playbooks {
        tab: crate::app::PlaybookModalTab::Handbook,
        selected_row: 0,
        scroll: 0,
        mode: crate::app::PlaybookModalMode::Browse,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListPlaybooks).await;
        if let Some(slug) = state.active_playbook.clone() {
            let _ = tx.send(ClientFrame::GetPlaybook { name: slug }).await;
        }
    }
}

pub(super) async fn open_evolution(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Evolution {
        tab: crate::app::EvolutionTab::Skills,
        selected: 0,
        creating: false,
        name: String::new(),
        objective: String::new(),
        eval_cmd: String::new(),
        protected_paths: String::new(),
        focus: 0,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListEvolution).await;
        let _ = tx.send(ClientFrame::GetAutoConfirm).await;
    }
}

pub(super) async fn open_epic_planner(
    spec: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let trimmed = spec.trim().to_owned();
    if !trimmed.is_empty() {
        let Some(bot_id) = state.active_bot().map(|b| b.id) else {
            state.status_banner = Some("Select a bot first".to_owned());
            return;
        };
        if state.demo_mode {
            state.status_banner = Some(format!("Demo Epic planner started: `{trimmed}`"));
        } else if let Some(tx) = client_tx {
            let _ = tx
                .send(ClientFrame::PlanEpic {
                    bot_id,
                    coder_bot_id: Some(bot_id),
                    reviewer_bot_id: None,
                    board: Some(state.kanban_board.clone()),
                    spec: trimmed,
                    ship: None,
                    auto_merge: None,
                    auto_approve: None,
                })
                .await;
            state.status_banner = Some("Epic DAG planner started…".to_owned());
        }
        return;
    }
    let default_coder = if state.bots.is_empty() {
        0
    } else {
        state.selected_bot_idx + 1
    };
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::PlanEpic {
            spec: String::new(),
            coder_idx: default_coder,
            reviewer_idx: 0,
            ship_idx: 0,
            auto_merge_idx: 0,
            auto_approve_idx: 0,
            field: 0,
        },
    };
}

/// `/epic report [board]` / menu: opens the Kanban board (loading tasks) and its epic report
/// for `board`, else the current board filter.
async fn open_epic_report_view(
    board: Option<String>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let board = board.or_else(|| state.kanban_board_filter.clone());
    if !matches!(state.modal, Modal::Kanban { .. }) {
        open_kanban(state, client_tx).await;
    }
    super::modals_v04::open_epic_report(board, state, client_tx).await;
}

/// `/epic settings [board]` / menu: opens the Kanban board (loading tasks) and the ship
/// settings form for `board`, else the active target board.
async fn open_board_settings_view(
    board: Option<String>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let board = board.unwrap_or_else(|| state.active_kanban_target_board());
    if !matches!(state.modal, Modal::Kanban { .. }) {
        open_kanban(state, client_tx).await;
    }
    super::modals_v04::open_kanban_board_settings(board, state, client_tx).await;
}

/// `/epic plans` / `/plans` / menu: opens the Kanban board (loading tasks) and its plans list.
async fn open_epic_plans_view(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    if matches!(state.modal, Modal::Kanban { .. }) {
        super::modals_v04::open_kanban_plans(state, client_tx).await;
    } else {
        // `open_kanban` already fetches tasks and plans.
        open_kanban(state, client_tx).await;
        state.modal = Modal::Kanban {
            status_filter: None,
            selected: 0,
            mode: KanbanModalMode::Plans { selected: 0 },
        };
    }
}

/// Board an `/epic approve|reject` without a board acts on: the open plan the Kanban banner
/// shows, else the active target board.
fn current_plan_board(state: &AppState) -> String {
    state
        .banner_kanban_plan()
        .map_or_else(|| state.active_kanban_target_board(), |p| p.board.clone())
}

async fn handle_playbook_slash_arg(
    arg: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        open_playbooks(state, client_tx).await;
        return;
    }
    let mut parts = trimmed.splitn(3, char::is_whitespace);
    let sub = parts.next().unwrap_or("").to_ascii_lowercase();
    let pb = parts.next().map(str::trim).unwrap_or("").to_owned();
    let rest = parts.next().map(str::trim).unwrap_or("").to_owned();

    match sub.as_str() {
        "init" if !pb.is_empty() => {
            open_playbooks(state, client_tx).await;
            if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::InitPlaybook { name: pb.clone() })
                    .await;
            }
            state.status_banner = Some(format!("Initializing playbook `{pb}`…"));
        }
        "search" if !pb.is_empty() && !rest.is_empty() => {
            state.active_playbook = Some(pb.clone());
            state.playbook_consult = None;
            state.modal = Modal::Playbooks {
                tab: crate::app::PlaybookModalTab::Search,
                selected_row: 0,
                scroll: 0,
                mode: crate::app::PlaybookModalMode::Browse,
            };
            if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::SearchPlaybook {
                        playbook: pb,
                        query: rest,
                        limit: 12,
                        context: true,
                    })
                    .await;
            }
        }
        "ingest" if !pb.is_empty() && !rest.is_empty() => {
            state.active_playbook = Some(pb.clone());
            open_playbooks(state, client_tx).await;
            if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::IngestPlaybookSource {
                        playbook: pb.clone(),
                        target: rest,
                        bot_id: None,
                        lang: None,
                        vision: None,
                        text_only: false,
                        max_frames: None,
                    })
                    .await;
            }
            state.status_banner = Some(format!("Started ingesting into `{pb}`…"));
        }
        "queue" if !pb.is_empty() && !rest.is_empty() => {
            state.active_playbook = Some(pb.clone());
            open_playbooks(state, client_tx).await;
            if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::AddPlaybookQueue {
                        playbook: pb.clone(),
                        targets: vec![rest],
                    })
                    .await;
            }
            state.status_banner = Some(format!("Queued item in `{pb}`"));
        }
        "synthesize" | "synth" if !pb.is_empty() => {
            state.active_playbook = Some(pb.clone());
            open_playbooks(state, client_tx).await;
            if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::SynthesizePlaybook {
                        playbook: pb.clone(),
                        topic: (!rest.is_empty()).then_some(rest),
                        bot_id: None,
                        lang: None,
                        min_guide_sources: Some(2),
                    })
                    .await;
            }
            state.status_banner = Some(format!("Synthesizing `{pb}`…"));
        }
        "consult" if !pb.is_empty() && !rest.is_empty() => {
            state.active_playbook = Some(pb.clone());
            state.playbook_consult = None;
            state.modal = Modal::Playbooks {
                tab: crate::app::PlaybookModalTab::Search,
                selected_row: 0,
                scroll: 0,
                mode: crate::app::PlaybookModalMode::Browse,
            };
            if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::ConsultPlaybook {
                        playbook: pb.clone(),
                        question: rest,
                        bot_id: None,
                        lang: None,
                        limit: Some(6),
                    })
                    .await;
            }
            state.status_banner = Some(format!("Consulting `{pb}`…"));
        }
        _ => {
            // Treat bare `/playbook <slug>` as opening that playbook directly.
            state.active_playbook = Some(sub);
            open_playbooks(state, client_tx).await;
        }
    }
}

/// Opens a chat deliverable path using macOS `open` or Linux `xdg-open` without blocking the UI.
pub(super) fn open_deliverable_path(path: &str, state: &mut AppState) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    match Command::new(opener)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => {
            state.status_banner = Some(format!("Opened {path}"));
        }
        Err(err) => {
            state.status_banner = Some(format!("Failed to open file: {err}"));
        }
    }
}

pub(super) async fn activate_top_nav_tab(
    tab: TopNavTab,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match tab {
        TopNavTab::Chat => {
            state.modal = Modal::None;
            state.focus = Focus::Composer;
        }
        TopNavTab::NeedsYou => open_needs_you(state, client_tx).await,
        TopNavTab::Mission => open_mission(state, client_tx).await,
        TopNavTab::Kanban => open_kanban(state, client_tx).await,
        TopNavTab::Playbooks => open_playbooks(state, client_tx).await,
        TopNavTab::Memory => open_memory(String::new(), state, client_tx).await,
        TopNavTab::Rooms => open_rooms(state, client_tx).await,
        TopNavTab::Jobs => open_jobs(state, client_tx).await,
        TopNavTab::Inbox => open_postfach(state, client_tx).await,
        TopNavTab::Audit => open_audit(state, client_tx).await,
        TopNavTab::Hooks => open_hooks(state, client_tx).await,
        TopNavTab::Hosts => open_hosts(state, client_tx).await,
        TopNavTab::Evolution => open_evolution(state, client_tx).await,
    }
    state.trigger_view_sweep();
}

pub(super) async fn activate_empty_action(
    action: EmptyChatAction,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match action {
        EmptyChatAction::NewBot => state.open_create_bot_modal(),
        EmptyChatAction::Onboarding => state.open_onboarding(),
        EmptyChatAction::NewThread => open_create_thread_modal(state, false),
        EmptyChatAction::WorktreeThread => open_create_thread_modal(state, true),
        EmptyChatAction::SwitchModel => {
            state.open_model_picker();
        }
        EmptyChatAction::OpenKanban => open_kanban(state, client_tx).await,
        EmptyChatAction::SetGoal => {
            state.composer_set("/goal ");
            state.focus = Focus::Composer;
        }
        EmptyChatAction::OpenMemory => open_memory(String::new(), state, client_tx).await,
        EmptyChatAction::OpenRooms => open_rooms(state, client_tx).await,
        EmptyChatAction::OpenJobs => open_jobs(state, client_tx).await,
    }
}

pub(super) async fn run_worktree_action(
    action: WorktreeActionKind,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(session_id) = state.selected_session_id else {
        state.status_banner = Some("Select a session first".to_owned());
        return;
    };
    if state.demo_mode {
        match action {
            WorktreeActionKind::Diff => {
                let title = state
                    .active_session()
                    .map_or_else(|| "Worktree Diff".to_owned(), |s| s.title.clone());
                let sample_diff = "\
diff --git a/crates/hespa-daemon/src/server.rs b/crates/hespa-daemon/src/server.rs
index 8b21d40..a3f9c12 100644
--- a/crates/hespa-daemon/src/server.rs
+++ b/crates/hespa-daemon/src/server.rs
@@ -42,4 +42,6 @@ pub fn build_router(state: Arc<DaemonState>) -> Router {
     Router::new()
-        .route(\"/ws\", get(ws_handler))
+        .route(\"/ws\", get(ws_handler))
+        .route(\"/mcp\", post(mcp_http_handler))
+        .route(\"/health\", get(health_handler))
         .with_state(state)
 }"
                .to_owned();
                state.diff_files = vec![hespa_proto::WorktreeDiffFile {
                    path: "crates/hespa-daemon/src/server.rs".to_owned(),
                    status: "M".to_owned(),
                    additions: 3,
                    deletions: 1,
                    patch: sample_diff.clone(),
                }];
                state.diff_branch = "hespa/demo-worktree".to_owned();
                state.diff_base_branch = "main".to_owned();
                state.diff_pr_url = None;
                state.modal = Modal::DiffView {
                    session_id,
                    task_id: None,
                    title,
                    diff: sample_diff,
                    scroll: 0,
                    selected_file: 0,
                    typing_comment: false,
                    comment_input: String::new(),
                };
            }
            WorktreeActionKind::Merge | WorktreeActionKind::RebaseMerge => {
                if matches!(state.modal, Modal::DiffView { .. }) {
                    state.modal = Modal::None;
                }
                state.status_banner = Some("Worktree merged".to_owned());
            }
            WorktreeActionKind::CreatePr => {
                state.status_banner = Some("Opened GitHub PR (demo)".to_owned());
            }
            WorktreeActionKind::Discard => {
                if matches!(state.modal, Modal::DiffView { .. }) {
                    state.modal = Modal::None;
                }
                state.status_banner = Some("Worktree discarded".to_owned());
            }
        }
    } else if let Some(tx) = client_tx {
        if action == WorktreeActionKind::Diff {
            let _ = tx.send(ClientFrame::WorktreeDiffFiles { session_id }).await;
            let _ = tx.send(ClientFrame::GetReviewDraft { session_id }).await;
            state.status_banner = Some("Loading file-by-file worktree diff…".to_owned());
        } else {
            let _ = tx
                .send(ClientFrame::WorktreeAction { session_id, action })
                .await;
            state.status_banner = Some(match action {
                WorktreeActionKind::Diff => "Loading worktree diff…".to_owned(),
                WorktreeActionKind::Merge => "Merging worktree…".to_owned(),
                WorktreeActionKind::RebaseMerge => "Rebasing & merging worktree…".to_owned(),
                WorktreeActionKind::CreatePr => "Pushing & opening GitHub PR…".to_owned(),
                WorktreeActionKind::Discard => "Discarding worktree…".to_owned(),
            });
        }
    }
}

pub(super) fn toggle_mouse_capture(state: &mut AppState) {
    set_mouse_capture(state, !state.mouse_capture_enabled);
}

/// Turns mouse capture on (wheel scrolling, clickable cards, in-app selection) or off
/// (the terminal's own drag-select and scrollback).
pub(super) fn set_mouse_capture(state: &mut AppState, on: bool) {
    state.mouse_capture_enabled = on;
    if !on {
        state.chat_selection = None;
    }
    state.status_banner = Some(if on {
        "Mouse capture on: drag to select and copy, wheel scrolls".to_owned()
    } else {
        "Mouse capture off: the terminal selects natively (/mouse on to restore)".to_owned()
    });
}

/// Copies a chat selection and says how much was copied.
pub(super) fn copy_chat_selection(state: &mut AppState, text: &str) {
    copy_to_clipboard(text);
    let n = text.chars().count();
    state.status_banner = Some(if n == 1 {
        "Copied 1 character".to_owned()
    } else {
        format!("Copied {n} characters")
    });
}

pub(super) async fn send_permission_decision(
    state: &mut AppState,
    session_id: Uuid,
    request_id: String,
    behavior: PermissionBehavior,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let remote_host = state
        .active_remote
        .as_ref()
        .and_then(|(h, _, sid)| (*sid == session_id).then(|| h.clone()));

    state.status_banner = Some(decision_banner(
        state.pending_prompt(session_id, &request_id),
        &behavior,
    ));
    if state.demo_mode {
        if let Some(list) = state.pending_permissions.get_mut(&session_id) {
            list.retain(|p| p.request_id != request_id);
        }
    } else if let Some(tx) = client_tx {
        if let Some(host_name) = remote_host {
            let _ = tx
                .send(ClientFrame::RemoteRespondPermission {
                    host_name,
                    session_id,
                    request_id,
                    behavior,
                })
                .await;
        } else {
            let _ = tx
                .send(ClientFrame::RespondPermission {
                    session_id,
                    request_id,
                    behavior,
                })
                .await;
        }
    }
}

/// Sends the answers of an `AskUserQuestion` prompt (`AnswerQuestion`, or
/// `RemoteAnswerQuestion` for a remote-host session). Demo mode answers locally.
pub(super) async fn send_question_answers(
    state: &mut AppState,
    session_id: Uuid,
    request_id: String,
    answers: BTreeMap<String, String>,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let remote_host = state
        .active_remote
        .as_ref()
        .and_then(|(h, _, sid)| (*sid == session_id).then(|| h.clone()));
    state.status_banner = Some(match answers.len() {
        1 => "Answer sent".to_owned(),
        n => format!("{n} answers sent"),
    });
    if state
        .stashed_question
        .as_ref()
        .is_some_and(|d| d.request_id == request_id)
    {
        state.stashed_question = None;
    }
    if state.demo_mode {
        if let Some(list) = state.pending_permissions.get_mut(&session_id) {
            list.retain(|p| p.request_id != request_id);
        }
    } else if let Some(tx) = client_tx {
        let frame = match remote_host {
            Some(host_name) => ClientFrame::RemoteAnswerQuestion {
                host_name,
                session_id,
                request_id,
                answers,
            },
            None => ClientFrame::AnswerQuestion {
                session_id,
                request_id,
                answers,
            },
        };
        let _ = tx.send(frame).await;
    }
}

pub(super) fn paste_from_clipboard(state: &mut AppState) {
    match read_system_clipboard() {
        ClipboardPayload::Attachments(atts) => {
            state.focus = Focus::Composer;
            let msg = state.queue_attachments(atts);
            state.status_banner = Some(msg);
        }
        ClipboardPayload::Text(text) => {
            state.focus = Focus::Composer;
            state.composer_insert_str(&text);
        }
        ClipboardPayload::Empty => {
            state.status_banner = Some("Clipboard is empty".to_owned());
        }
    }
}

pub(super) fn copy_last_reply(state: &mut AppState) {
    let Some(text) = state.latest_assistant_text().map(str::to_owned) else {
        state.status_banner = Some("No reply to copy".to_owned());
        return;
    };
    copy_to_clipboard(&text);
    state.status_banner = Some("Copied last reply".to_owned());
}

pub(super) fn copy_last_code_block(state: &mut AppState) {
    let Some(code) = state.latest_assistant_code_block() else {
        state.status_banner = Some("No code block to copy".to_owned());
        return;
    };
    copy_to_clipboard(&code);
    state.status_banner = Some("Copied last code block".to_owned());
}

pub(super) fn copy_code_block_by_idx(idx: usize, state: &mut AppState) {
    let Some(code) = state.chat_code_block(idx) else {
        state.status_banner = Some("Code block unavailable".to_owned());
        return;
    };
    copy_to_clipboard(&code);
    if let Some(sid) = state.active_session_id() {
        state.copied_code_block = Some((sid, idx, state.tick));
    }
    state.status_banner = Some(format!(
        "Copied code block ({} chars)",
        code.chars().count()
    ));
}

thread_local! {
    /// What tests "copied": unit tests never touch the real clipboard or stdout.
    static TEST_CLIPBOARD: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Text the last `copy_to_clipboard` call on this thread received (tests only).
#[cfg(test)]
pub(crate) fn take_test_clipboard() -> Option<String> {
    TEST_CLIPBOARD.with(|c| c.borrow_mut().take())
}

/// Copies `text` to the system clipboard using native tools (`pbcopy`, `wl-copy`, `xclip`)
/// with an OSC 52 terminal escape fallback (also emitted over SSH so remote terminals sync).
pub(super) fn copy_to_clipboard(text: &str) {
    if cfg!(test) {
        TEST_CLIPBOARD.with(|c| *c.borrow_mut() = Some(text.to_owned()));
        return;
    }
    let copied = if cfg!(target_os = "macos") {
        pipe_to_command("pbcopy", &[], text)
    } else {
        pipe_to_command("wl-copy", &[], text)
            || pipe_to_command("xclip", &["-selection", "clipboard"], text)
            || pipe_to_command("xsel", &["--clipboard", "--input"], text)
    };

    if !copied || std::env::var_os("SSH_TTY").is_some() {
        let encoded = base64_encode(text.as_bytes());
        let mut stdout = io::stdout();
        let _ = write!(stdout, "\x1b]52;c;{encoded}\x07");
        let _ = stdout.flush();
    }
}

fn pipe_to_command(cmd: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(text.as_bytes()).is_err()
    {
        return false;
    }
    child.wait().is_ok_and(|status| status.success())
}

pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub(super) async fn execute_command_action(
    action: CommandAction,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) -> bool {
    match action {
        CommandAction::SwitchBot => {
            state.open_bot_switcher();
            state.trigger_modal_scrim();
        }
        CommandAction::SwitchModel => {
            state.open_model_picker();
        }
        CommandAction::SwitchEffort => {
            state.open_effort_picker();
        }
        CommandAction::SwitchMode => {
            state.open_mode_picker();
        }
        CommandAction::ToggleSendMode => {
            toggle_inbox_mode(state);
        }
        CommandAction::OpenNeedsYou => open_needs_you(state, client_tx).await,
        CommandAction::OpenMission => open_mission(state, client_tx).await,
        CommandAction::NewBot => state.open_create_bot_modal(),
        CommandAction::NewEndpointBot => state.open_create_endpoint_bot("", None),
        CommandAction::EditBot => {
            state.open_edit_bot_modal();
        }
        CommandAction::NewThread => open_create_thread_modal(state, false),
        CommandAction::WorktreeThread => open_create_thread_modal(state, true),
        CommandAction::WorktreeDiff => {
            run_worktree_action(WorktreeActionKind::Diff, state, client_tx).await;
        }
        CommandAction::OpenCheckpoints => open_checkpoints(state, client_tx).await,
        CommandAction::UndoRewind => undo_last_rewind(state, client_tx).await,
        CommandAction::ForkSession => open_fork_modal(state),
        CommandAction::MessageActions => open_message_actions(None, state, client_tx).await,
        CommandAction::EditLastMessage => edit_last_message(state),
        CommandAction::SearchHistory => open_search_modal(state),
        CommandAction::OpenMemory => open_memory(String::new(), state, client_tx).await,
        CommandAction::OpenRooms => open_rooms(state, client_tx).await,
        CommandAction::ViewJobs => open_jobs(state, client_tx).await,
        CommandAction::NewReminder => remind("", state, client_tx).await,
        CommandAction::OpenPostfach => open_postfach(state, client_tx).await,
        CommandAction::OpenLibrary => open_library(state, client_tx).await,
        CommandAction::OpenCatalog => {
            super::modals_catalog::open_catalog(state, client_tx).await;
        }
        CommandAction::OpenRecipes => {
            super::modals_catalog::open_recipes(state, None, client_tx).await;
        }
        CommandAction::OpenKnowledge => open_knowledge(String::new(), state, client_tx).await,
        CommandAction::OpenAudit => open_audit(state, client_tx).await,
        CommandAction::OpenKanban => open_kanban(state, client_tx).await,
        CommandAction::OpenPlaybooks => open_playbooks(state, client_tx).await,
        CommandAction::OpenEvolution => open_evolution(state, client_tx).await,
        CommandAction::PlanEpic => open_epic_planner(String::new(), state, client_tx).await,
        CommandAction::EpicReport => open_epic_report_view(None, state, client_tx).await,
        CommandAction::EpicPlans => open_epic_plans_view(state, client_tx).await,
        CommandAction::BoardSettings => open_board_settings_view(None, state, client_tx).await,
        CommandAction::OpenHooks => open_hooks(state, client_tx).await,
        CommandAction::OpenConfigIssues => {
            super::modals_config::open_config_issues(state, client_tx).await;
        }
        CommandAction::OpenMaintenance => {
            super::modals_maintenance::open_maintenance(state, client_tx).await;
        }
        CommandAction::OpenQuota => open_quota(state, client_tx).await,
        CommandAction::OpenTasks => state.open_tasks_modal(),
        CommandAction::OpenToolOutput => {
            state.open_tool_output(None);
        }
        CommandAction::OpenHosts => open_hosts(state, client_tx).await,
        CommandAction::OpenOnboarding => state.open_onboarding(),
        CommandAction::CopyLastReply => copy_last_reply(state),
        CommandAction::SendToChannel => {
            state.composer_set("/send ");
            state.status_banner = Some(
                "/send <telegram|discord|slack|matrix|signal|email>[:chat] [--file <path>] [text] — without text the last reply"
                    .to_owned(),
            );
        }
        CommandAction::ToggleTools => state.toggle_all_tools(),
        CommandAction::ToggleMouse => toggle_mouse_capture(state),
        CommandAction::ToggleSidebar => toggle_sidebar(state),
        CommandAction::ToggleTheme => {
            let next = if state.theme.name == "light" {
                "neutral"
            } else {
                "light"
            };
            state.theme = crate::theme::Theme::resolve(next);
            state.status_banner = Some(format!("Theme → {}", state.theme.name));
        }
        CommandAction::ReplayIntro => {
            state.modal = Modal::None;
            state.motion.animations_enabled = true;
            state.start_intro();
        }
        CommandAction::OpenUpdates => {
            super::modals_update::open_updates(state, client_tx).await;
        }
        CommandAction::PairDevice => {
            super::modals_devices::open_pairing(state, client_tx).await;
        }
        CommandAction::OpenDevices => {
            super::modals_devices::open_devices(state, client_tx).await;
        }
        CommandAction::OpenChannels => {
            super::modals_channels::open_channels(state, client_tx).await;
        }
        CommandAction::OpenIdentities => {
            super::modals_identity::run_identity_command("", state, client_tx).await;
        }
        CommandAction::OpenHub => {
            super::modals_hub::open_hub(state, client_tx).await;
        }
        CommandAction::ShowShortcuts => {
            state.modal = Modal::Help;
            state.trigger_modal_scrim();
        }
        CommandAction::Quit => return true,
    }
    false
}

/// Sends `ClientFrame::Unsubscribe` when leaving `prev_sid` for a different session.
pub(super) async fn unsubscribe_if_leaving(
    prev_sid: Option<Uuid>,
    next_sid: Option<Uuid>,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if let (Some(old), Some(tx)) = (prev_sid, client_tx)
        && prev_sid != next_sid
    {
        let _ = tx.send(ClientFrame::Unsubscribe { session_id: old }).await;
    }
}

pub(super) async fn select_bot_by_idx(
    idx: usize,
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
    state.permission_reject = None;
    state.selected_bot_idx = idx;
    if let Some(bot) = state.active_bot() {
        let bid = bot.id;
        let next_sid = state
            .sessions_by_bot
            .get(&bid)
            .and_then(|s| s.first())
            .map(|s| s.id);
        state.selected_session_id = next_sid;
        state.scroll_offset = 0;
        unsubscribe_if_leaving(prev_sid, next_sid, client_tx).await;
        if let Some(tx) = client_tx {
            let _ = tx.send(ClientFrame::ListSessions { bot_id: bid }).await;
            if let Some(sid) = next_sid {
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
    }
}

pub(super) async fn activate_sidebar_entry(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
    toggle_groups: bool,
) -> bool {
    let entries = state.sidebar_entries();
    let Some(entry) = entries.get(state.sidebar_cursor).cloned() else {
        return false;
    };
    let was_remote = state.active_remote.is_some();
    let prev_sid = if !was_remote {
        state.selected_session_id
    } else {
        None
    };
    match entry {
        SidebarEntry::KanbanGroup { bot_id, .. } => {
            if toggle_groups && !state.expanded_kanban_groups.remove(&bot_id) {
                state.expanded_kanban_groups.insert(bot_id);
            }
            return true;
        }
        SidebarEntry::ArchiveGroup { bot_id, .. } => {
            if toggle_groups && !state.expanded_archive_groups.remove(&bot_id) {
                state.expanded_archive_groups.insert(bot_id);
            }
            return true;
        }
        SidebarEntry::BotHeader { bot_idx, .. } => {
            state.active_remote = None;
            state.pending_remote_connect = None;
            state.permission_reject = None;
            if state.selected_bot_idx != bot_idx || was_remote {
                select_bot_by_idx(bot_idx, state, client_tx).await;
            }
        }
        SidebarEntry::SessionRow { session_id, .. } => {
            state.active_remote = None;
            state.pending_remote_connect = None;
            state.permission_reject = None;
            if state.selected_session_id != Some(session_id) || was_remote {
                state.selected_session_id = Some(session_id);
                state.scroll_offset = 0;
                unsubscribe_if_leaving(prev_sid, Some(session_id), client_tx).await;
                if let Some(tx) = client_tx {
                    let after_seq = state.last_seq_for_session(session_id);
                    let _ = tx
                        .send(ClientFrame::Subscribe {
                            session_id,
                            after_seq,
                            tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                        })
                        .await;
                    let _ = tx.send(ClientFrame::MarkRead { session_id }).await;
                }
            }
        }
    }
    false
}

pub(super) fn find_session_in_state(state: &AppState, session_id: Uuid) -> Option<&Session> {
    state
        .sessions_by_bot
        .values()
        .flat_map(|list| list.iter())
        .find(|s| s.id == session_id)
}

pub(super) fn open_rename_session_modal(session_id: Uuid, state: &mut AppState) {
    let Some(sess) = find_session_in_state(state, session_id) else {
        state.status_banner = Some("Select a thread first".to_owned());
        return;
    };
    state.modal = Modal::RenameSession {
        session_id,
        title: sess.title.clone(),
    };
    state.trigger_modal_scrim();
}

pub(super) fn open_delete_session_modal(session_id: Uuid, state: &mut AppState) {
    let Some(sess) = find_session_in_state(state, session_id) else {
        state.status_banner = Some("Select a thread first".to_owned());
        return;
    };
    if sess.kind == SessionKind::Main {
        state.status_banner = Some("Main session cannot be deleted".to_owned());
        return;
    }
    state.modal = Modal::ConfirmDeleteSession {
        session_id,
        title: sess.title.clone(),
    };
    state.trigger_modal_scrim();
}

pub(super) async fn rename_session_now(
    session_id: Uuid,
    title: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let trimmed = title.trim().to_owned();
    if trimmed.is_empty() {
        state.status_banner = Some("Title cannot be empty".to_owned());
        return;
    }
    if state.demo_mode {
        for list in state.sessions_by_bot.values_mut() {
            if let Some(s) = list.iter_mut().find(|s| s.id == session_id) {
                s.title = trimmed.clone();
                s.updated_at = chrono::Utc::now();
                crate::app::sort_sessions_in_place(list);
                break;
            }
        }
        state.status_banner = Some(format!("Renamed to `{trimmed}`"));
    } else if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::RenameSession {
                session_id,
                title: trimmed.clone(),
            })
            .await;
        state.status_banner = Some(format!("Renamed to `{trimmed}`"));
    }
}

pub(super) async fn toggle_pin_session(
    session_id: Uuid,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(sess) = find_session_in_state(state, session_id) else {
        state.status_banner = Some("Select a thread first".to_owned());
        return;
    };
    let next_pinned = !sess.pinned;
    let label = if next_pinned { "Pinned" } else { "Unpinned" };
    if state.demo_mode {
        for list in state.sessions_by_bot.values_mut() {
            if let Some(s) = list.iter_mut().find(|s| s.id == session_id) {
                s.pinned = next_pinned;
                crate::app::sort_sessions_in_place(list);
                break;
            }
        }
        state.status_banner = Some(format!("{label} thread"));
    } else if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::PinSession {
                session_id,
                pinned: next_pinned,
            })
            .await;
        state.status_banner = Some(format!("{label} thread"));
    }
}

pub(super) async fn toggle_archive_session(
    session_id: Uuid,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(sess) = find_session_in_state(state, session_id).cloned() else {
        state.status_banner = Some("Select a thread first".to_owned());
        return;
    };
    if sess.kind == SessionKind::Main {
        state.status_banner = Some("Main session cannot be archived".to_owned());
        return;
    }
    let next_archived = !sess.archived;
    let label = if next_archived {
        "Archived"
    } else {
        "Restored"
    };
    if state.demo_mode {
        if let Some(list) = state.sessions_by_bot.get_mut(&sess.bot_id) {
            if let Some(s) = list.iter_mut().find(|s| s.id == session_id) {
                s.archived = next_archived;
                if next_archived {
                    s.pinned = false;
                }
            }
            crate::app::sort_sessions_in_place(list);
            if next_archived && state.selected_session_id == Some(session_id) {
                state.selected_session_id = list
                    .iter()
                    .find(|s| s.kind == SessionKind::Main)
                    .or_else(|| list.iter().find(|s| !s.archived))
                    .map(|s| s.id);
                state.scroll_offset = 0;
            }
        }
        state.status_banner = Some(format!("{label} thread"));
    } else if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::ArchiveSession {
                session_id,
                archived: next_archived,
            })
            .await;
        state.status_banner = Some(format!("{label} thread"));
    }
}

pub(super) async fn delete_session_now(
    session_id: Uuid,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(sess) = find_session_in_state(state, session_id).cloned() else {
        return;
    };
    if sess.kind == SessionKind::Main {
        state.status_banner = Some("Main session cannot be deleted".to_owned());
        return;
    }
    if state.demo_mode {
        if let Some(list) = state.sessions_by_bot.get_mut(&sess.bot_id) {
            list.retain(|s| s.id != session_id);
        }
        state.events_by_session.remove(&session_id);
        state.stream_buffer.remove(&session_id);
        state.thinking_buffer.remove(&session_id);
        if state.selected_session_id == Some(session_id) {
            state.selected_session_id = state
                .sessions_by_bot
                .get(&sess.bot_id)
                .and_then(|list| {
                    list.iter()
                        .find(|s| s.kind == SessionKind::Main)
                        .or_else(|| list.first())
                })
                .map(|s| s.id);
            state.scroll_offset = 0;
        }
        state.status_banner = Some("Thread deleted".to_owned());
    } else if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::DeleteSession { session_id }).await;
    }
}

pub(super) async fn apply_bot_model(
    model: Option<String>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(bot_id) = state.active_bot().map(|b| b.id) else {
        state.status_banner = Some("No active bot".to_owned());
        return;
    };
    let label = model.as_deref().unwrap_or("default").to_owned();
    if let Some(bot) = state.bots.iter_mut().find(|b| b.id == bot_id) {
        bot.model = model.clone();
    }
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx
            .send(ClientFrame::UpdateBot {
                bot_id,
                spec: UpdateBotSpec {
                    model: Some(model),
                    ..Default::default()
                },
            })
            .await;
    }
    state.status_banner = Some(format!("Model → {label}"));
}

/// `/persona overwrite`: writes the active bot's persona into its persona files even
/// where the persona text was edited by hand (evolved context and the User Core block
/// are kept).
async fn overwrite_persona_files(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(bot_id) = state.active_bot().map(|b| b.id) else {
        state.status_banner = Some("No active bot".to_owned());
        return;
    };
    if state.demo_mode {
        state.status_banner = Some(format!(
            "Persona files rewritten · {}",
            hespa_proto::PERSONA_NEXT_CONVERSATION_NOTE
        ));
        return;
    }
    if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::UpdateBot {
                bot_id,
                spec: UpdateBotSpec {
                    force_persona: true,
                    ..Default::default()
                },
            })
            .await;
        state.status_banner = Some("Rewriting persona files…".to_owned());
    }
}

pub(super) async fn apply_bot_effort(
    effort: ReasoningEffort,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(bot_id) = state.active_bot().map(|b| b.id) else {
        state.status_banner = Some("No active bot".to_owned());
        return;
    };
    if let Some(bot) = state.bots.iter_mut().find(|b| b.id == bot_id) {
        bot.effort = effort;
    }
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx
            .send(ClientFrame::UpdateBot {
                bot_id,
                spec: UpdateBotSpec {
                    effort: Some(effort),
                    ..Default::default()
                },
            })
            .await;
    }
    state.status_banner = Some(format!("Effort → {}", effort.as_str()));
}

pub(super) async fn apply_bot_mode(
    mode: PermissionMode,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(bot_id) = state.active_bot().map(|b| b.id) else {
        state.status_banner = Some("No active bot".to_owned());
        return;
    };
    if let Some(bot) = state.bots.iter_mut().find(|b| b.id == bot_id) {
        bot.permissions = mode;
    }
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx
            .send(ClientFrame::UpdateBot {
                bot_id,
                spec: UpdateBotSpec {
                    permissions: Some(mode),
                    ..Default::default()
                },
            })
            .await;
    }
    state.status_banner = Some(format!("Mode → {}", mode.as_cli_arg()));
}

pub(super) async fn cycle_active_bot_mode(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(current) = state.active_bot().map(|b| b.permissions) else {
        state.status_banner = Some("No active bot".to_owned());
        return;
    };
    let next = next_permission_mode(current);
    apply_bot_mode(next, state, client_tx).await;
}

pub(super) fn set_inbox_mode(mode: InboxMode, state: &mut AppState) {
    state.inbox_mode = mode;
    state.status_banner = Some(match mode {
        InboxMode::Steer => "Send mode → steer (mid-turn on Claude Code and Codex)".to_owned(),
        InboxMode::Queue => "Send mode → queue".to_owned(),
    });
}

pub(super) fn toggle_inbox_mode(state: &mut AppState) {
    let next = match state.inbox_mode {
        InboxMode::Queue => InboxMode::Steer,
        InboxMode::Steer => InboxMode::Queue,
    };
    set_inbox_mode(next, state);
}

fn active_session_running(state: &AppState) -> bool {
    state
        .active_session()
        .is_some_and(|s| s.status == SessionStatus::Running)
}

/// Toast for the offline demo, which has no daemon to report the steer outcome.
fn demo_send_toast(mode: InboxMode, state: &AppState) -> Option<String> {
    if !active_session_running(state) {
        return None;
    }
    let steered = mode == InboxMode::Steer
        && state
            .active_bot()
            .is_some_and(|b| b.engine.supports_mid_turn_steer());
    Some(crate::app::steer_outcome_toast(steered).to_owned())
}

pub(super) async fn send_user_message(
    text: String,
    mode: InboxMode,
    attachments: Vec<Attachment>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.scroll_offset = 0;
    // `@bot@host message` to a registered peer goes through the hub.
    if attachments.is_empty()
        && let Some((target, body)) = state.hub_address(&text)
    {
        super::modals_hub::send_hub(target, body, state, client_tx).await;
        return;
    }
    if let Some((host_name, _, sid)) = state.active_remote.clone() {
        if state.demo_mode {
            let next_seq = state.last_seq_for_session(sid) + 1;
            state
                .events_by_session
                .entry(sid)
                .or_default()
                .push(SessionEvent {
                    seq: next_seq,
                    session_id: sid,
                    ts: chrono::Utc::now(),
                    payload: EventPayload::UserMessage {
                        steered: false,
                        delivery_id: Uuid::new_v4(),
                        text,
                        attachments,
                        origin: None,
                    },
                });
        } else if let Some(tx) = client_tx {
            let _ = tx
                .send(ClientFrame::RemoteSendMessage {
                    host_name,
                    session_id: sid,
                    delivery_id: Uuid::new_v4(),
                    text,
                })
                .await;
        }
        return;
    }

    if state.demo_mode {
        if let Some(sid) = state.selected_session_id {
            let next_seq = state.last_seq_for_session(sid) + 1;
            state
                .events_by_session
                .entry(sid)
                .or_default()
                .push(SessionEvent {
                    seq: next_seq,
                    session_id: sid,
                    ts: chrono::Utc::now(),
                    payload: EventPayload::UserMessage {
                        steered: false,
                        delivery_id: Uuid::new_v4(),
                        text,
                        attachments,
                        origin: None,
                    },
                });
            if let Some(toast) = demo_send_toast(mode, state) {
                state.status_banner = Some(toast);
            }
        } else {
            state.status_banner = Some("Select a session first".to_owned());
        }
    } else if let (Some(sid), Some(tx)) = (state.selected_session_id, client_tx) {
        send_to_session(sid, text, mode, attachments, state, tx).await;
    } else if state.selected_session_id.is_none() {
        state.status_banner = Some("Select a session first".to_owned());
    }
}

pub(super) async fn execute_slash_command(
    cmd: SlashCommand,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match cmd {
        SlashCommand::Model(arg) => {
            if arg.trim().is_empty() {
                state.open_model_picker();
            } else {
                let engine = state
                    .active_bot()
                    .map_or(EngineKind::ClaudeCode, |b| b.engine);
                let resolved = state.resolve_model_arg(engine, &arg);
                apply_bot_model(resolved, state, client_tx).await;
            }
        }
        SlashCommand::Effort(arg) => {
            if arg.trim().is_empty() {
                state.open_effort_picker();
            } else if let Some(effort) = parse_effort_arg(&arg) {
                apply_bot_effort(effort, state, client_tx).await;
            } else {
                state.status_banner =
                    Some("Unknown effort (default, low, medium, high, xhigh, max)".to_owned());
            }
        }
        SlashCommand::Mode(arg) => {
            if arg.trim().is_empty() {
                state.open_mode_picker();
            } else if let Some(mode) = parse_permission_mode_arg(&arg) {
                apply_bot_mode(mode, state, client_tx).await;
            } else {
                state.status_banner =
                    Some("Unknown mode (bypass, acceptEdits, plan, manual)".to_owned());
            }
        }
        SlashCommand::Steer(arg) => {
            let msg = arg.trim().to_owned();
            if msg.is_empty() {
                set_inbox_mode(InboxMode::Steer, state);
            } else {
                let attachments = std::mem::take(&mut state.pending_attachments);
                send_user_message(msg, InboxMode::Steer, attachments, state, client_tx).await;
            }
        }
        SlashCommand::Queue(arg) => {
            let msg = arg.trim().to_owned();
            if msg.is_empty() {
                set_inbox_mode(InboxMode::Queue, state);
            } else {
                let attachments = std::mem::take(&mut state.pending_attachments);
                send_user_message(msg, InboxMode::Queue, attachments, state, client_tx).await;
            }
        }
        SlashCommand::Goal(arg) => {
            execute_goal_slash(&arg, state, client_tx).await;
        }
        SlashCommand::Loop(arg) => {
            execute_loop_slash(&arg, state, client_tx).await;
        }
        SlashCommand::Btw(question) => {
            let q = question.trim().to_owned();
            if q.is_empty() {
                state.status_banner = Some("Usage: /btw <question>".to_owned());
            } else if let Some(session_id) = state.active_session_id() {
                if state.demo_mode {
                    state.btw_overlay = Some(BtwOverlay {
                        question: q.clone(),
                        answer: format!("Side answer (demo) for `{q}` — active stream untouched."),
                        error: None,
                    });
                    state.status_banner = Some("Side answer ready (Esc to dismiss)".to_owned());
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::AskBtw {
                            session_id,
                            question: q,
                        })
                        .await;
                    state.status_banner = Some("Asking /btw in background…".to_owned());
                }
            } else {
                state.status_banner = Some("Select a session first".to_owned());
            }
        }
        SlashCommand::Background(prompt) => {
            let p = prompt.trim().to_owned();
            if p.is_empty() {
                state.status_banner = Some("Usage: /bg <prompt>".to_owned());
            } else if let Some(bot_id) = state.active_bot().map(|b| b.id) {
                if state.demo_mode {
                    let title: String = p.chars().take(28).collect();
                    let now = chrono::Utc::now();
                    state
                        .sessions_by_bot
                        .entry(bot_id)
                        .or_default()
                        .push(Session {
                            context: None,
                            id: Uuid::new_v4(),
                            bot_id,
                            kind: SessionKind::Thread,
                            engine_session_id: Uuid::new_v4(),
                            title: title.clone(),
                            status: SessionStatus::Running,
                            parent_id: state.selected_session_id,
                            worktree_path: None,
                            unread_count: 0,
                            parked: None,
                            pinned: false,
                            archived: false,
                            last_seq: 0,
                            created_at: now,
                            updated_at: now,
                        });
                    state.status_banner = Some(format!("Background thread `{title}` started"));
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::RunBackground {
                            bot_id,
                            prompt: p,
                            title: None,
                        })
                        .await;
                    state.status_banner = Some("Starting background thread…".to_owned());
                }
            } else {
                state.status_banner = Some("Select a bot first".to_owned());
            }
        }
        SlashCommand::Handoff(arg) => match parse_handoff_command(&arg) {
            Ok(parsed) => {
                let Some(session_id) = state.active_session_id() else {
                    state.status_banner = Some("Select a session first".to_owned());
                    return;
                };
                if state.demo_mode {
                    state.status_banner =
                        Some(format!("Handoff → {}: sent recap", parsed.target.as_str()));
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::HandoffSession {
                            session_id,
                            target: parsed.target,
                            chat_id: parsed.chat_id,
                        })
                        .await;
                    state.status_banner =
                        Some(format!("Sending recap to {}…", parsed.target.as_str()));
                }
            }
            Err(msg) => {
                state.status_banner = Some(msg.to_owned());
            }
        },
        SlashCommand::Send(arg) => send_to_channel(&arg, state, client_tx).await,
        SlashCommand::Save(arg) => {
            let parsed = parse_save_command(&arg);
            let Some(session_id) = state.active_session_id() else {
                state.status_banner = Some("Select a session first".to_owned());
                return;
            };
            state.pending_export_filename = parsed.filename.clone();
            if state.demo_mode {
                let fname = parsed
                    .filename
                    .unwrap_or_else(|| format!("session.{}", parsed.format.extension()));
                state.status_banner = Some(format!("Saved {fname} (0 secrets redacted)"));
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::ExportSession {
                        session_id,
                        format: parsed.format,
                        redact_secrets: true,
                    })
                    .await;
                state.status_banner = Some(format!("Exporting {}…", parsed.format.as_str()));
            }
        }
        SlashCommand::Kanban => open_kanban(state, client_tx).await,
        SlashCommand::Playbooks(arg) => {
            handle_playbook_slash_arg(arg, state, client_tx).await;
        }
        SlashCommand::Evolution => open_evolution(state, client_tx).await,
        SlashCommand::Epic(spec) => open_epic_planner(spec, state, client_tx).await,
        SlashCommand::EpicReport(board) => open_epic_report_view(board, state, client_tx).await,
        SlashCommand::BoardSettings(board) => {
            open_board_settings_view(board, state, client_tx).await;
        }
        SlashCommand::EpicPlans => open_epic_plans_view(state, client_tx).await,
        SlashCommand::EpicApprove(board) => {
            let board = board.unwrap_or_else(|| current_plan_board(state));
            super::modals_v04::approve_kanban_plan(board, state, client_tx).await;
        }
        SlashCommand::EpicReject(rest) => {
            let fallback = current_plan_board(state);
            let (board, feedback) = crate::app::kanban_ship::split_reject_arg(
                rest.as_deref(),
                &state.kanban_plans,
                &fallback,
            );
            if feedback.is_some() {
                super::modals_v04::reject_kanban_plan(board, feedback, state, client_tx).await;
            } else {
                if !matches!(state.modal, Modal::Kanban { .. }) {
                    open_kanban(state, client_tx).await;
                }
                super::modals_v04::open_reject_plan(board, false, state);
            }
        }
        SlashCommand::Hooks => open_hooks(state, client_tx).await,
        SlashCommand::ConfigIssues => {
            super::modals_config::open_config_issues(state, client_tx).await;
        }
        SlashCommand::Maintenance => {
            super::modals_maintenance::open_maintenance(state, client_tx).await;
        }
        SlashCommand::Bots => {
            state.open_bot_switcher();
            state.trigger_modal_scrim();
        }
        SlashCommand::NewBot => state.open_create_bot_modal(),
        SlashCommand::NewEndpointBot => state.open_create_endpoint_bot("", None),
        SlashCommand::EditBot => {
            state.open_edit_bot_modal();
        }
        SlashCommand::Persona(arg) => match arg.trim().to_ascii_lowercase().as_str() {
            "" => {
                state.open_edit_bot_modal();
            }
            "overwrite" | "reset" | "force" => overwrite_persona_files(state, client_tx).await,
            _ => {
                state.status_banner =
                    Some("Usage: /persona (edit) · /persona overwrite".to_owned());
            }
        },
        SlashCommand::NewThread(title) => {
            if title.is_empty() {
                open_create_thread_modal(state, false);
            } else {
                create_thread_now(title, false, state, client_tx).await;
            }
        }
        SlashCommand::WorktreeThread(title) => {
            if title.is_empty() {
                open_create_thread_modal(state, true);
            } else {
                create_thread_now(title, true, state, client_tx).await;
            }
        }
        SlashCommand::ForkSession(arg) => {
            let (at_seq, title) = crate::app::commands::parse_fork_arg(&arg);
            if at_seq.is_some() {
                fork_session_at(title, at_seq, state, client_tx).await;
            } else if title.is_empty() {
                open_fork_modal(state);
            } else {
                fork_session_now(title, state, client_tx).await;
            }
        }
        SlashCommand::MessageActions(seq) => open_message_actions(seq, state, client_tx).await,
        SlashCommand::EditLastMessage => edit_last_message(state),
        SlashCommand::PinSession => {
            if let Some(sid) = state.selected_session_id {
                toggle_pin_session(sid, state, client_tx).await;
            } else {
                state.status_banner = Some("Select a thread first".to_owned());
            }
        }
        SlashCommand::ArchiveSession => {
            if let Some(sid) = state.selected_session_id {
                toggle_archive_session(sid, state, client_tx).await;
            } else {
                state.status_banner = Some("Select a thread first".to_owned());
            }
        }
        SlashCommand::RenameSession(title) => {
            if let Some(sid) = state.selected_session_id {
                if title.trim().is_empty() {
                    open_rename_session_modal(sid, state);
                } else {
                    rename_session_now(sid, title, state, client_tx).await;
                }
            } else {
                state.status_banner = Some("Select a thread first".to_owned());
            }
        }
        SlashCommand::DeleteSession => {
            if let Some(sid) = state.selected_session_id {
                open_delete_session_modal(sid, state);
            } else {
                state.status_banner = Some("Select a thread first".to_owned());
            }
        }
        SlashCommand::Memory(query) => open_memory(query, state, client_tx).await,
        SlashCommand::Remember(arg) => {
            if let Some((subject, predicate, object)) = parse_remember_arg(&arg) {
                let bot_id = state.active_bot().map(|b| b.id);
                if state.demo_mode {
                    let now = chrono::Utc::now();
                    state.memory_facts.insert(
                        0,
                        MemoryFact {
                            id: Uuid::new_v4(),
                            bot_id,
                            subject: subject.clone(),
                            predicate: predicate.clone(),
                            object,
                            valid_from: now,
                            valid_until: None,
                            observed_at: now,
                            source_session_id: state.selected_session_id,
                            source_seq: None,
                            epistemic: EpistemicState::Confirmed,
                            base_salience: 0.9,
                            access_count: 1,
                            superseded_by: None,
                            invalidation_reason: None,
                        },
                    );
                    state.recompute_memory_stats();
                    state.status_banner = Some(format!("Remembered: {subject} {predicate}"));
                } else if let Some(tx) = client_tx {
                    let spec = RememberFactSpec {
                        bot_id,
                        subject: subject.clone(),
                        predicate: predicate.clone(),
                        object,
                        valid_from: None,
                        source_session_id: state.selected_session_id,
                        source_seq: None,
                        epistemic: EpistemicState::Confirmed,
                        base_salience: Some(0.9),
                    };
                    let _ = tx.send(ClientFrame::RememberMemory { spec }).await;
                    state.status_banner = Some(format!("Saving memory: {subject} {predicate}…"));
                }
            } else {
                state.status_banner = Some(
                    "Usage: /remember <note> or /remember <subject> | <predicate> | <object>"
                        .to_owned(),
                );
            }
        }
        SlashCommand::Room => open_rooms(state, client_tx).await,
        SlashCommand::Audit => open_audit(state, client_tx).await,
        SlashCommand::Rewind(None) => open_checkpoints(state, client_tx).await,
        SlashCommand::Rewind(Some(seq)) => {
            if state.chat_message(seq).is_some() {
                run_message_action(
                    crate::app::message_actions::MessageAction::Rewind,
                    seq,
                    state,
                    client_tx,
                )
                .await;
            } else {
                state.status_banner = Some(format!("No message #{seq} in this thread"));
            }
        }
        SlashCommand::RewindUndo => undo_last_rewind(state, client_tx).await,
        SlashCommand::Library => open_library(state, client_tx).await,
        SlashCommand::Catalog => super::modals_catalog::open_catalog(state, client_tx).await,
        SlashCommand::Recipes => {
            super::modals_catalog::open_recipes(state, None, client_tx).await;
        }
        SlashCommand::Diff => {
            run_worktree_action(WorktreeActionKind::Diff, state, client_tx).await;
        }
        SlashCommand::Merge => {
            run_worktree_action(WorktreeActionKind::Merge, state, client_tx).await;
        }
        SlashCommand::Discard => {
            run_worktree_action(WorktreeActionKind::Discard, state, client_tx).await;
        }
        SlashCommand::Search(query) => {
            state.search_hits.clear();
            state.modal = Modal::Search {
                query: query.clone(),
                selected: 0,
            };
            if !query.is_empty() {
                if state.demo_mode {
                    state.run_demo_search(&query);
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::SearchHistory {
                            query,
                            bot_id: None,
                            limit: 20,
                        })
                        .await;
                }
            }
        }
        SlashCommand::Attach(path) => match state.attach_path(&path) {
            Ok(name) => state.status_banner = Some(format!("Attached {name}")),
            Err(msg) => state.status_banner = Some(msg.to_owned()),
        },
        SlashCommand::Paste => paste_from_clipboard(state),
        SlashCommand::ClearAttachments => {
            state.pending_attachments.clear();
            state.status_banner = Some("Attachments cleared".to_owned());
        }
        SlashCommand::Inbox => open_postfach(state, client_tx).await,
        SlashCommand::NeedsYou => open_needs_you(state, client_tx).await,
        SlashCommand::Mission => open_mission(state, client_tx).await,
        SlashCommand::Pairing => open_pairing_requests(state, client_tx).await,
        SlashCommand::Sandbox(arg) => {
            let Some(bot_id) = state.active_bot().map(|b| b.id) else {
                state.status_banner = Some("No active bot".to_owned());
                return;
            };
            let trimmed = arg.trim();
            if trimmed.is_empty() {
                let cur = state.bot_sandboxes.get(&bot_id);
                let mode_str = cur.map_or("off", |s| s.mode.as_str());
                let net_str = if cur.is_some_and(|s| s.network_none) {
                    "net:off"
                } else {
                    "net:allow"
                };
                state.status_banner = Some(format!(
                    "Sandbox: {mode_str} ({net_str}) — use /sandbox [off|docker|podman] [net:off|net:allow]"
                ));
                return;
            }
            let mut parts = trimmed.split_whitespace();
            let first = parts.next().unwrap_or("");
            let Some(mode) = SandboxMode::from_str_loose(first) else {
                state.status_banner =
                    Some("Unknown sandbox mode (use off, docker, or podman)".to_owned());
                return;
            };
            let existing = state.bot_sandboxes.get(&bot_id).cloned();
            let mut network_none = existing.as_ref().is_some_and(|s| s.network_none);
            if let Some(second) = parts.next() {
                match second.to_ascii_lowercase().as_str() {
                    "net:off" | "none" | "offline" | "isolated" => network_none = true,
                    "net:allow" | "allow" | "online" => network_none = false,
                    _ => {}
                }
            }
            let image = existing.and_then(|s| s.image);
            let cfg = BotSandboxConfig {
                bot_id,
                mode,
                image: image.clone(),
                network_none,
            };
            if mode == SandboxMode::Off {
                state.bot_sandboxes.remove(&bot_id);
            } else {
                state.bot_sandboxes.insert(bot_id, cfg);
            }
            if !state.demo_mode
                && let Some(tx) = client_tx
            {
                let _ = tx
                    .send(ClientFrame::SetBotSandbox {
                        bot_id,
                        mode,
                        image,
                        network_none,
                    })
                    .await;
            }
            let net_lbl = if mode == SandboxMode::Off {
                String::new()
            } else if network_none {
                " (net:off)".to_owned()
            } else {
                " (net:allow)".to_owned()
            };
            state.status_banner = Some(format!("Sandbox → {}{net_lbl}", mode.as_str()));
        }
        SlashCommand::Jobs => open_jobs(state, client_tx).await,
        SlashCommand::Remind(arg) => remind(&arg, state, client_tx).await,
        SlashCommand::Knowledge(query) => open_knowledge(query, state, client_tx).await,
        SlashCommand::Hosts => open_hosts(state, client_tx).await,
        SlashCommand::Onboard => state.open_onboarding(),
        SlashCommand::Quota => open_quota(state, client_tx).await,
        SlashCommand::Tasks => state.open_tasks_modal(),
        SlashCommand::ToolOutput => {
            state.open_tool_output(None);
        }
        SlashCommand::OpenImage => {
            if super::modals_image::open_image_viewer(state, None) {
                state.trigger_modal_scrim();
            }
        }
        SlashCommand::Copy => copy_last_reply(state),
        SlashCommand::CopyCode => copy_last_code_block(state),
        SlashCommand::Theme(arg) => {
            let target = if arg.trim().is_empty() {
                state.theme.next_builtin_name()
            } else {
                arg.trim()
            };
            state.theme = crate::theme::Theme::resolve(target);
            state.status_banner = Some(format!(
                "Theme → {} ({})",
                state.theme.name,
                crate::theme::Theme::BUILTIN_NAMES.join(" · ")
            ));
        }
        SlashCommand::Mouse(arg) => match arg.to_ascii_lowercase().as_str() {
            "" | "toggle" => toggle_mouse_capture(state),
            "on" => set_mouse_capture(state, true),
            "off" => set_mouse_capture(state, false),
            _ => state.status_banner = Some("Usage: /mouse on | off | toggle".to_owned()),
        },
        SlashCommand::Intro => {
            state.modal = Modal::None;
            state.motion.animations_enabled = true;
            state.start_intro();
        }
        SlashCommand::Update(arg) => {
            super::modals_update::run_update_slash(&arg, state, client_tx).await;
        }
        SlashCommand::PairDevice => {
            super::modals_devices::open_pairing(state, client_tx).await;
        }
        SlashCommand::Devices => {
            super::modals_devices::open_devices(state, client_tx).await;
        }
        SlashCommand::Channels => {
            super::modals_channels::open_channels(state, client_tx).await;
        }
        SlashCommand::Identity(arg) => {
            super::modals_identity::run_identity_command(&arg, state, client_tx).await;
        }
        SlashCommand::Hub(arg) => {
            super::modals_hub::run_hub_slash(&arg, state, client_tx).await;
        }
        SlashCommand::Menu => {
            open_menu(state);
            state.trigger_modal_scrim();
        }
        SlashCommand::Clear => {
            state.composer_clear();
            state.pending_attachments.clear();
            if let Some(session_id) = state.active_session_id() {
                state.stream_buffer.remove(&session_id);
                state.thinking_buffer.remove(&session_id);
                if state.demo_mode {
                    let next_seq = state.last_seq_for_session(session_id) + 1;
                    state
                        .events_by_session
                        .entry(session_id)
                        .or_default()
                        .push(SessionEvent {
                            seq: next_seq,
                            session_id,
                            ts: chrono::Utc::now(),
                            payload: EventPayload::SystemNotice {
                                message: "Context cleared — next message starts a fresh session."
                                    .to_owned(),
                            },
                        });
                    state.scroll_offset = 0;
                } else if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::ClearSession { session_id }).await;
                }
            }
            state.status_banner = Some("Context cleared".to_owned());
        }
        SlashCommand::Help => {
            state.modal = Modal::Help;
            state.trigger_modal_scrim();
        }
    }
}

pub(super) async fn send_engine_slash_command(
    cmd_str: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let mode = state.inbox_mode;
    if let Some((host_name, _, sid)) = state.active_remote.clone() {
        if let Some(tx) = client_tx {
            let _ = tx
                .send(ClientFrame::RemoteSendMessage {
                    host_name,
                    session_id: sid,
                    delivery_id: Uuid::new_v4(),
                    text: cmd_str,
                })
                .await;
        }
    } else if let (Some(sid), Some(tx)) = (state.selected_session_id, client_tx) {
        send_to_session(sid, cmd_str, mode, Vec::new(), state, tx).await;
    }
}

/// Sends a message to the selected local session. While a turn runs, a queued message
/// says so right away; a steer-mode message waits for the daemon's `UserMessage` event,
/// which says whether it joined the running turn or was queued.
async fn send_to_session(
    sid: Uuid,
    text: String,
    mode: InboxMode,
    attachments: Vec<Attachment>,
    state: &mut AppState,
    tx: &mpsc::Sender<ClientFrame>,
) {
    let delivery_id = Uuid::new_v4();
    let running = active_session_running(state);
    if running && mode == InboxMode::Steer {
        state.pending_steers.insert(delivery_id);
    }
    let _ = tx
        .send(ClientFrame::SendMessage {
            session_id: sid,
            delivery_id,
            text,
            mode,
            attachments,
            untrusted: false,
            origin: None,
        })
        .await;
    if running && mode == InboxMode::Queue {
        state.status_banner = Some(crate::app::steer_outcome_toast(false).to_owned());
    }
}

pub(super) async fn create_thread_now(
    title: String,
    worktree: bool,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(bot_id) = state.active_bot().map(|b| b.id) else {
        state.status_banner = Some("Select a bot first".to_owned());
        return;
    };
    if state.demo_mode {
        let now = chrono::Utc::now();
        let new_id = Uuid::new_v4();
        let parent_id = state.selected_session_id;
        let wt_path = worktree.then(|| format!("~/hespa/worktrees/{title}"));
        state
            .sessions_by_bot
            .entry(bot_id)
            .or_default()
            .push(Session {
                context: None,
                id: new_id,
                bot_id,
                kind: SessionKind::Thread,
                engine_session_id: Uuid::new_v4(),
                title: title.clone(),
                status: SessionStatus::Idle,
                parent_id,
                worktree_path: wt_path,
                unread_count: 0,
                parked: None,
                pinned: false,
                archived: false,
                last_seq: 0,
                created_at: now,
                updated_at: now,
            });
        state.selected_session_id = Some(new_id);
        state.status_banner = Some(if worktree {
            format!("Worktree thread `{title}` ready")
        } else {
            format!("Thread `{title}` ready")
        });
    } else if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::CreateThread {
                bot_id,
                title,
                worktree,
                id: None,
                untrusted: false,
            })
            .await;
    }
}

pub(super) async fn fork_session_now(
    title: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    fork_session_at(title, None, state, client_tx).await;
}

/// Forks the selected session: the whole conversation, or with `at_seq` the events up
/// to that message (the daemon hands them to the fork's fresh engine conversation).
pub(super) async fn fork_session_at(
    title: String,
    at_seq: Option<i64>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(session_id) = state.selected_session_id else {
        state.status_banner = Some("Select a session first".to_owned());
        return;
    };
    if state.demo_mode {
        let Some(bot_id) = state.active_bot().map(|b| b.id) else {
            return;
        };
        let now = chrono::Utc::now();
        let new_id = Uuid::new_v4();
        let cloned_events: Vec<hespa_proto::SessionEvent> = state
            .events_by_session
            .get(&session_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|ev| at_seq.is_none_or(|at| ev.seq <= at))
            .map(|mut ev| {
                ev.session_id = new_id;
                ev
            })
            .collect();
        let last_seq = cloned_events.iter().map(|e| e.seq).max().unwrap_or(0);
        let title = if title.trim().is_empty() {
            let parent = state
                .find_session(session_id)
                .map_or_else(|| "thread".to_owned(), |s| s.title.clone());
            at_seq.map_or_else(
                || format!("Fork of {parent}"),
                |at| format!("Fork of {parent} at #{at}"),
            )
        } else {
            title
        };
        state.events_by_session.insert(new_id, cloned_events);
        state
            .sessions_by_bot
            .entry(bot_id)
            .or_default()
            .push(Session {
                context: None,
                id: new_id,
                bot_id,
                kind: SessionKind::Thread,
                engine_session_id: Uuid::new_v4(),
                title: title.clone(),
                status: SessionStatus::Idle,
                parent_id: Some(session_id),
                worktree_path: None,
                unread_count: 0,
                parked: None,
                pinned: false,
                archived: false,
                last_seq,
                created_at: now,
                updated_at: now,
            });
        state.selected_session_id = Some(new_id);
        state.scroll_offset = 0;
        state.status_banner = Some(format!("Forked `{title}`"));
    } else if let Some(tx) = client_tx {
        if at_seq.is_some() {
            state.pending_fork_parent = Some(session_id);
            state.status_banner = Some("Forking…".to_owned());
        }
        let _ = tx
            .send(ClientFrame::ForkSession {
                session_id,
                title,
                at_seq,
            })
            .await;
    }
}

/// `/resend`: puts the newest user message back into the composer.
pub(super) fn edit_last_message(state: &mut AppState) {
    match state.last_user_message_seq() {
        Some(seq) => {
            if let Some(message) = state.chat_message(seq) {
                state.composer_set(&message.text);
                state.focus = Focus::Composer;
                state.status_banner =
                    Some("Edit the message and press Enter to send it again".to_owned());
            }
        }
        None => state.status_banner = Some("No message of yours in this thread".to_owned()),
    }
}

/// Opens the actions popup for the message at `seq` (default: the newest message) and
/// loads the session's checkpoints for "Rewind to here".
pub(super) async fn open_message_actions(
    seq: Option<i64>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(session_id) = state
        .selected_session_id
        .filter(|_| state.active_remote.is_none())
    else {
        state.status_banner = Some("Select a local thread first".to_owned());
        return;
    };
    let target = match seq {
        Some(seq) => state.chat_message(seq),
        None => state.chat_messages().pop(),
    };
    let Some(message) = target else {
        state.status_banner = Some(match seq {
            Some(seq) => format!("No message #{seq} in this thread"),
            None => "No messages in this thread yet".to_owned(),
        });
        return;
    };
    state.request_chat_jump(session_id, message.seq);
    state.modal = Modal::MessageActions {
        seq: message.seq,
        selected: 0,
    };
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::ListCheckpoints { session_id }).await;
    }
}

/// Runs one message action.
pub(super) async fn run_message_action(
    action: crate::app::message_actions::MessageAction,
    seq: i64,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    use crate::app::message_actions::MessageAction;
    let Some(message) = state.chat_message(seq) else {
        state.modal = Modal::None;
        return;
    };
    match action {
        MessageAction::Copy => {
            copy_to_clipboard(&message.text);
            state.status_banner = Some(format!("Copied message #{seq}"));
            state.modal = Modal::None;
        }
        MessageAction::Fork => {
            state.modal = Modal::None;
            fork_session_at(String::new(), Some(seq), state, client_tx).await;
        }
        MessageAction::Rewind => {
            let Some(session_id) = state.selected_session_id else {
                return;
            };
            if let Some(cp) = state.rewind_checkpoint_for(seq) {
                let label = format!("message #{seq} ({})", cp.label);
                open_rewind_confirm(session_id, cp.id, label, None, state, client_tx).await;
            } else if !state.checkpoints_loaded() {
                if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::ListCheckpoints { session_id }).await;
                }
                state.status_banner =
                    Some("Loading checkpoints… press r again in a moment".to_owned());
            } else {
                state.status_banner = Some(format!(
                    "No checkpoint after #{seq}: no turn started since, so the files are already at this state"
                ));
                state.modal = Modal::None;
            }
        }
        MessageAction::EditResend => {
            state.modal = Modal::None;
            state.composer_set(&message.text);
            state.focus = Focus::Composer;
            state.status_banner =
                Some("Edit the message and press Enter to send it again".to_owned());
        }
    }
}

/// Opens the restore confirmation for a checkpoint and asks the daemon what the restore
/// would change (demo mode: a canned preview). `back_selected` is the `Checkpoints` row to
/// return to on Esc (`None`: close).
pub(super) async fn open_rewind_confirm(
    session_id: Uuid,
    checkpoint_id: Uuid,
    label: String,
    back_selected: Option<usize>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.rewind_preview = state
        .demo_mode
        .then(|| crate::app::demo_rewind_preview(checkpoint_id));
    state.modal = Modal::RewindConfirm {
        session_id,
        checkpoint_id,
        label,
        back_selected,
        scroll: 0,
    };
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx
            .send(ClientFrame::PreviewRewind {
                session_id,
                checkpoint_id,
            })
            .await;
    }
}

pub(super) fn create_demo_bot_from_spec(state: &mut AppState, spec: CreateBotSpec) {
    let now = chrono::Utc::now();
    let bot_id = Uuid::new_v4();
    let main_id = Uuid::new_v4();
    let bot_name = spec.name.clone();
    let bot = Bot {
        acp: spec.acp,
        id: bot_id,
        name: spec.name,
        engine: spec.engine,
        model: spec.model,
        effort: spec.effort,
        auth_mode: spec.auth_mode,
        workspace_path: spec.workspace_path,
        persona: spec.persona,
        permissions: spec.permissions,
        created_at: now,
        isolated_profile: None,
    };
    let main_session = Session {
        context: None,
        id: main_id,
        bot_id,
        kind: SessionKind::Main,
        engine_session_id: Uuid::new_v4(),
        title: "Main".to_owned(),
        status: SessionStatus::Idle,
        parent_id: None,
        worktree_path: None,
        unread_count: 0,
        parked: None,
        pinned: false,
        archived: false,
        last_seq: 0,
        created_at: now,
        updated_at: now,
    };
    state.active_remote = None;
    state.pending_remote_connect = None;
    state.bots.push(bot);
    state.selected_bot_idx = state.bots.len().saturating_sub(1);
    state.sessions_by_bot.insert(bot_id, vec![main_session]);
    state.selected_session_id = Some(main_id);
    state.focus = Focus::Composer;
    state.status_banner = Some(format!("Bot `{bot_name}` ready"));
}

pub(super) fn slugify_folder(name: &str) -> String {
    let slug: String = name
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if slug.is_empty() {
        "bot".to_owned()
    } else {
        slug
    }
}

pub(super) async fn trigger_memory_recall(
    query: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let trimmed = query.trim().to_owned();
    if trimmed.is_empty() {
        state.memory_recalled.clear();
        return;
    }
    if state.demo_mode {
        state.run_demo_memory_recall(&trimmed);
    } else if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::RecallMemory {
                query: trimmed,
                bot_id: None,
                as_of: None,
                limit: 20,
            })
            .await;
    }
}

pub(super) async fn execute_goal_slash(
    arg: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(session_id) = state.active_session_id() else {
        state.status_banner = Some("Select a session first".to_owned());
        return;
    };
    let parsed = match parse_goal_command(arg) {
        Ok(p) => p,
        Err(msg) => {
            state.status_banner = Some(msg.to_owned());
            return;
        }
    };
    match parsed {
        ParsedGoalCommand::GateList => {
            if let Some(goal) = state.goals_by_session.get(&session_id) {
                let gates = goal.all_gates();
                if gates.is_empty() {
                    state.status_banner = Some("No quality gates set".to_owned());
                } else {
                    let labels: Vec<String> =
                        gates.iter().map(hespa_proto::QualityGate::label).collect();
                    state.status_banner = Some(format!("Gates: {}", labels.join(" ; ")));
                }
            } else {
                state.status_banner = Some("No active goal".to_owned());
            }
        }
        ParsedGoalCommand::Set {
            objective,
            contract,
            quality_gates,
            max_turns,
        } => {
            if state.demo_mode {
                let now = chrono::Utc::now();
                state.goals_by_session.insert(
                    session_id,
                    SessionGoal {
                        id: Uuid::new_v4(),
                        session_id,
                        objective: objective.clone(),
                        contract,
                        subgoals: Vec::new(),
                        quality_gates,
                        staged_gates: Vec::new(),
                        max_turns,
                        turns_used: 0,
                        status: GoalStatus::Active,
                        last_gate_summary: None,
                        created_at: now,
                        updated_at: now,
                    },
                );
                state.status_banner = Some(format!("Goal set: {objective}"));
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::SetGoal {
                        session_id,
                        objective,
                        contract,
                        subgoals: Vec::new(),
                        quality_gates,
                        max_turns,
                    })
                    .await;
            }
        }
        ParsedGoalCommand::Action(action) => {
            if state.demo_mode {
                match action {
                    GoalActionKind::Clear => {
                        state.goals_by_session.remove(&session_id);
                        state.status_banner = Some("Goal cleared".to_owned());
                    }
                    GoalActionKind::Pause => {
                        if let Some(g) = state.goals_by_session.get_mut(&session_id) {
                            g.status = GoalStatus::Paused;
                        }
                        state.status_banner = Some("Goal paused".to_owned());
                    }
                    GoalActionKind::Resume => {
                        if let Some(g) = state.goals_by_session.get_mut(&session_id) {
                            g.status = GoalStatus::Active;
                        }
                        state.status_banner = Some("Goal resumed".to_owned());
                    }
                    GoalActionKind::AddSubgoal { text } => {
                        if let Some(g) = state.goals_by_session.get_mut(&session_id) {
                            g.subgoals.push(text);
                        }
                        state.status_banner = Some("Subgoal added".to_owned());
                    }
                    GoalActionKind::AddGate { command } => {
                        if let Some(g) = state.goals_by_session.get_mut(&session_id) {
                            g.quality_gates.push(command);
                        }
                        state.status_banner = Some("Quality gate added".to_owned());
                    }
                    GoalActionKind::ClearGates => {
                        if let Some(g) = state.goals_by_session.get_mut(&session_id) {
                            g.quality_gates.clear();
                        }
                        state.status_banner = Some("Quality gates cleared".to_owned());
                    }
                    _ => {
                        if let Some(g) = state.goals_by_session.get(&session_id) {
                            state.status_banner = Some(format!(
                                "Goal {} ({}/{})",
                                g.status.as_str(),
                                g.turns_used,
                                g.max_turns
                            ));
                        } else {
                            state.status_banner = Some("No active goal".to_owned());
                        }
                    }
                }
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::GoalAction { session_id, action })
                    .await;
            }
        }
    }
}

pub(super) async fn execute_loop_slash(
    arg: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(session_id) = state.active_session_id() else {
        state.status_banner = Some("Select a session first".to_owned());
        return;
    };
    let parsed = match parse_loop_command(arg) {
        Ok(p) => p,
        Err(msg) => {
            state.status_banner = Some(msg.to_owned());
            return;
        }
    };
    match parsed {
        ParsedLoopCommand::Set {
            prompt,
            interval_secs,
            max_ticks,
        } => {
            if state.demo_mode {
                let now = chrono::Utc::now();
                let delay = interval_secs.unwrap_or(60);
                state.loops_by_session.insert(
                    session_id,
                    SessionLoop {
                        id: Uuid::new_v4(),
                        session_id,
                        prompt: prompt.clone(),
                        interval_secs,
                        current_delay_secs: delay,
                        max_ticks,
                        ticks_fired: 0,
                        next_run_at: now + chrono::Duration::seconds(delay as i64),
                        status: LoopStatus::Active,
                        last_reply_hash: None,
                        created_at: now,
                        updated_at: now,
                    },
                );
                state.status_banner = Some(format!("Loop started: {prompt}"));
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::SetLoop {
                        session_id,
                        prompt,
                        interval_secs,
                        max_ticks,
                    })
                    .await;
            }
        }
        ParsedLoopCommand::Action(action) => {
            if state.demo_mode {
                match action {
                    LoopActionKind::Stop => {
                        state.loops_by_session.remove(&session_id);
                        state.status_banner = Some("Loop stopped".to_owned());
                    }
                    LoopActionKind::Pause => {
                        if let Some(l) = state.loops_by_session.get_mut(&session_id) {
                            l.status = LoopStatus::Paused;
                        }
                        state.status_banner = Some("Loop paused".to_owned());
                    }
                    LoopActionKind::Resume => {
                        if let Some(l) = state.loops_by_session.get_mut(&session_id) {
                            l.status = LoopStatus::Active;
                        }
                        state.status_banner = Some("Loop resumed".to_owned());
                    }
                    LoopActionKind::Status => {
                        if let Some(l) = state.loops_by_session.get(&session_id) {
                            state.status_banner = Some(format!(
                                "Loop {} ({}/{})",
                                l.status.as_str(),
                                l.ticks_fired,
                                l.max_ticks
                            ));
                        } else {
                            state.status_banner = Some("No active loop".to_owned());
                        }
                    }
                }
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::LoopAction { session_id, action })
                    .await;
            }
        }
    }
}

pub(super) async fn add_library_item_now(
    spec: CreateLibraryItemSpec,
    label: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if state.demo_mode {
        if !state.library_items.iter().any(|i| i.name == spec.name) {
            state.library_items.push(LibraryItem {
                id: Uuid::new_v4(),
                kind: spec.kind,
                name: spec.name,
                description: spec.description,
                content: spec.content,
                created_at: chrono::Utc::now(),
            });
            state.status_banner = Some(format!("Added {label}"));
        } else {
            state.status_banner = Some(format!("{label} already exists"));
        }
    } else if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::CreateLibraryItem { spec }).await;
        state.status_banner = Some(format!("Adding {label}…"));
    }
}

/// Splits a leading `--file <path>` (or `--file "<path with spaces>"`) off `rest`.
pub(crate) fn split_file_flag(rest: &str) -> (Option<String>, &str) {
    let rest = rest.trim();
    let Some(after) = rest.strip_prefix("--file") else {
        return (None, rest);
    };
    if !after.starts_with(char::is_whitespace) {
        return (None, rest);
    }
    let after = after.trim_start();
    let (path, tail) = match after.strip_prefix('"') {
        Some(quoted) => match quoted.split_once('"') {
            Some((path, tail)) => (path, tail),
            None => (quoted, ""),
        },
        None => after.split_once(char::is_whitespace).unwrap_or((after, "")),
    };
    let path = path.trim();
    ((!path.is_empty()).then(|| path.to_owned()), tail.trim())
}

/// `/send <target> [--file <path>] [text]`: sends `text` (or, without text and file, the
/// active session's last reply) and optionally a file on the daemon host to a chat channel
/// now. The daemon answers with `channel_sent`.
async fn send_to_channel(
    arg: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let arg = arg.trim();
    let (target, rest) = match arg.split_once(char::is_whitespace) {
        Some((target, rest)) => (target.trim(), rest),
        None => (arg, ""),
    };
    let (file, text) = split_file_flag(rest);
    let text = text.to_owned();
    if target.is_empty() {
        state.status_banner = Some(
            "Usage: /send <telegram|discord|slack|matrix|signal|email>[:chat] [--file <path>] [text]"
                .to_owned(),
        );
        return;
    }
    if let Err(err) = target.parse::<hespa_proto::DeliveryTarget>() {
        state.status_banner = Some(err);
        return;
    }
    let text = if text.is_empty() && file.is_none() {
        match state.latest_assistant_text() {
            Some(reply) => reply.to_owned(),
            None => {
                state.status_banner = Some("Nothing to send: no reply yet".to_owned());
                return;
            }
        }
    } else {
        text
    };
    if state.demo_mode {
        state.status_banner = Some(format!("Sent to {target} (demo)"));
        return;
    }
    let Some(tx) = client_tx else {
        state.status_banner = Some("Not connected to the daemon".to_owned());
        return;
    };
    let bot_id = state.active_bot().map(|b| b.id);
    let _ = tx
        .send(ClientFrame::SendToChannel {
            target: target.to_owned(),
            text,
            file,
            bot_id,
        })
        .await;
    state.status_banner = Some(format!("Sending to {target}…"));
}
