use super::*;

// ============================================================================
// WebSocket Wire Frames (v5)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    Hello {
        protocol_version: u32,
        client_name: String,
        client_version: String,
        /// Optional capabilities the client understands (e.g. [`FEATURE_UPDATE_STATUS`]).
        /// The daemon only sends frames gated on a feature to clients advertising it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        features: Vec<String>,
    },
    /// A request whose answers come back tagged with `request_id` ([`ServerFrame::Reply`]),
    /// ended by a [`ServerFrame::RequestDone`]. Only for daemons advertising
    /// [`crate::FEATURE_REQUEST_IDS`]; requests do not nest.
    Request {
        request_id: String,
        frame: Box<ClientFrame>,
    },
    Ping,
    ListBots,
    CreateBot {
        spec: CreateBotSpec,
    },
    UpdateBot {
        bot_id: Uuid,
        spec: UpdateBotSpec,
    },
    DeleteBot {
        bot_id: Uuid,
    },
    /// Lists the models of an OpenAI-compatible endpoint (`GET {base_url}/models`).
    /// The key is `api_key`, else the variable `api_key_env` (daemon environment or
    /// `secrets.env`), else the stored key of `bot_id`. `base_url` defaults to the bot's.
    /// Answered with `endpoint_models`; results are cached briefly unless `refresh`.
    ListEndpointModels {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key: Option<SecretString>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key_env: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_id: Option<Uuid>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        refresh: bool,
    },
    /// Stores the API key of a bot with an API-key or custom-endpoint auth mode in
    /// `<data_dir>/secrets.env` (mode 0600) and points the bot's `api_key_env` at it.
    /// A blank key removes the stored key (keyless local endpoints). Answered with
    /// `bot_updated`; the key itself is never sent back.
    SetBotApiKey {
        bot_id: Uuid,
        api_key: SecretString,
    },
    ListSessions {
        bot_id: Uuid,
    },
    CreateThread {
        bot_id: Uuid,
        title: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        worktree: bool,
        /// Client-chosen session id (lets bridges match the `session_updated` broadcast
        /// without comparing titles). Not supported together with `worktree`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Uuid>,
        /// Taint the thread from the start (it will hold external, untrusted content).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        untrusted: bool,
    },
    ForkSession {
        session_id: Uuid,
        title: String,
        /// Fork from this message: the new thread gets the events up to and including
        /// `seq` and a fresh engine conversation that receives them as context with its
        /// first message. `None` forks the whole conversation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_seq: Option<i64>,
    },
    /// Rename an existing thread/session cleanly.
    RenameSession {
        session_id: Uuid,
        title: String,
    },
    /// Pin or unpin a thread at the top of its bot's sidebar list.
    PinSession {
        session_id: Uuid,
        pinned: bool,
    },
    /// Archive or unarchive a non-main thread (moves it into/out of the collapsible Archive group).
    ArchiveSession {
        session_id: Uuid,
        archived: bool,
    },
    /// Permanently delete a non-main thread and its event history.
    DeleteSession {
        session_id: Uuid,
    },
    Subscribe {
        session_id: Uuid,
        after_seq: i64,
        /// Replay only the newest events after `after_seq` (about `tail`, widened back to
        /// the start of the turn they belong to) and describe the rest in `Replay::window`.
        /// Honoured for clients advertising [`FEATURE_PAGED_HISTORY`]; others (and `None`)
        /// get the full replay.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tail: Option<u32>,
    },
    /// Loads a page of durable events older than `before_seq` (answered with
    /// `OlderEvents`): the newest `limit` of them, extended down to `down_to_seq` when set
    /// (used to reach a search hit outside the loaded window).
    LoadOlderEvents {
        session_id: Uuid,
        before_seq: i64,
        #[serde(default = "default_history_page")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        down_to_seq: Option<i64>,
    },
    /// Loads a page of durable events newer than `after_seq` (answered with
    /// `NewerEvents`): the oldest `limit` of them. Closes the gap between a window
    /// loaded with `LoadEventsAround` and the live tail.
    LoadNewerEvents {
        session_id: Uuid,
        after_seq: i64,
        #[serde(default = "default_history_page")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    /// Loads a window of durable events around `seq` (answered with `EventsAround`): up
    /// to `radius` events before it and `radius` from it on. Used to jump to a message
    /// far outside the loaded history without loading everything in between.
    LoadEventsAround {
        session_id: Uuid,
        seq: i64,
        #[serde(default = "default_history_around")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        radius: u32,
    },
    Unsubscribe {
        session_id: Uuid,
    },
    SendMessage {
        session_id: Uuid,
        delivery_id: Uuid,
        text: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<InboxMode>", optional))]
        mode: InboxMode,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Attachment>>", optional))]
        attachments: Vec<Attachment>,
        /// External, untrusted content (e.g. email): the daemon taints the session before
        /// the message is enqueued and refuses it for a bot's Main session.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        untrusted: bool,
        /// Where the message came from. Channel bridges set their chat; omitted means a
        /// local client (TUI, Web PWA, CLI, editor).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<MessageOrigin>,
    },
    Interrupt {
        session_id: Uuid,
    },
    /// Resets the active engine conversation context for `session_id` (`/clear`)
    /// so the next turn starts cleanly on any engine.
    ClearSession {
        session_id: Uuid,
    },
    RespondPermission {
        session_id: Uuid,
        request_id: String,
        behavior: PermissionBehavior,
    },
    /// Answers a pending `AskUserQuestion` prompt: question text -> answer (selected
    /// option label, labels joined with [`prompts::MULTI_SELECT_SEPARATOR`], or free text).
    AnswerQuestion {
        session_id: Uuid,
        request_id: String,
        answers: std::collections::BTreeMap<String, String>,
    },
    SearchHistory {
        query: String,
        bot_id: Option<Uuid>,
        #[serde(default = "default_search_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    MarkRead {
        session_id: Uuid,
    },
    // Proactivity & Postfach
    ListJobs {
        bot_id: Option<Uuid>,
    },
    CreateJob {
        spec: CreateJobSpec,
    },
    UpdateJob {
        job_id: Uuid,
        spec: UpdateJobSpec,
    },
    RunJobNow {
        job_id: Uuid,
    },
    ListJobRuns {
        #[serde(default)]
        job_id: Option<Uuid>,
        #[serde(default = "default_job_runs_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    DeleteJob {
        job_id: Uuid,
    },
    ToggleJob {
        job_id: Uuid,
        enabled: bool,
    },
    ListPostfach {
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        unread_only: bool,
    },
    MarkPostfachRead {
        item_id: Uuid,
    },
    // Shared User Core & Knowledge Base
    ListProposals,
    ResolveProposal {
        proposal_id: Uuid,
        approve: bool,
    },
    ListKnowledge,
    SearchKnowledge {
        query: String,
    },
    /// Creates a shared document (replies with `knowledge_list`). An existing document
    /// is only replaced with `overwrite`; without it the save fails.
    SaveKnowledge {
        name: String,
        content: String,
        #[serde(default)]
        overwrite: bool,
    },
    /// Deletes a shared document (replies with `knowledge_list`); vault notes are never
    /// deleted.
    DeleteKnowledge {
        name: String,
    },
    /// Full text of one document (shared or `vault:<path>`), answered with `KnowledgeDocument`.
    ReadKnowledge {
        name: String,
    },
    // Bi-Temporal ACT-R Cognitive Memory
    ListMemory {
        bot_id: Option<Uuid>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        include_invalidated: bool,
        #[serde(default = "default_memory_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    RecallMemory {
        query: String,
        bot_id: Option<Uuid>,
        #[serde(default)]
        as_of: Option<DateTime<Utc>>,
        #[serde(default = "default_recall_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    RememberMemory {
        spec: RememberFactSpec,
    },
    ConfirmMemory {
        fact_id: Uuid,
    },
    InvalidateMemory {
        fact_id: Uuid,
        #[serde(default)]
        reason: Option<String>,
    },
    MemoryHistory {
        subject: String,
        #[serde(default)]
        predicate: Option<String>,
    },
    /// Renders every fact (optionally one bot's scope plus global facts) as JSON or
    /// Markdown; answered with `MemoryExported`.
    ExportMemory {
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        include_invalidated: bool,
        #[serde(default)]
        format: MemoryExportFormat,
    },
    /// Permanently deletes a fact and its whole supersession history (indexes, access
    /// log, embeddings, audit mentions). Requires `confirm: true`.
    ForgetMemory {
        fact_id: Uuid,
        #[serde(default)]
        confirm: bool,
    },
    /// Runs the memory review now; answered with `MemoryReview`.
    ReviewMemory {
        #[serde(default)]
        bot_id: Option<Uuid>,
    },
    /// Compacts the access log now; answered with `MemoryCompacted`.
    CompactMemory,
    // War-Rooms
    ListRooms,
    CreateRoom {
        name: String,
        bot_ids: Vec<Uuid>,
    },
    DeleteRoom {
        room_id: Uuid,
    },
    ListRoomMessages {
        room_id: Uuid,
    },
    SendRoomMessage {
        room_id: Uuid,
        text: String,
    },
    // Git Worktree Actions & Turn Checkpoints (`/rewind`)
    WorktreeAction {
        session_id: Uuid,
        action: WorktreeActionKind,
    },
    ListCheckpoints {
        session_id: Uuid,
    },
    RewindCheckpoint {
        session_id: Uuid,
        checkpoint_id: Uuid,
    },
    /// Asks what restoring a checkpoint would change (answered with `rewind_preview`).
    PreviewRewind {
        session_id: Uuid,
        checkpoint_id: Uuid,
    },
    /// Undoes a restore: brings back the pre-rewind snapshot `backup_ref` (the `undo_ref`
    /// of a `rewind_result`), or the workspace's newest one when omitted. Answered with
    /// `rewind_undone`.
    UndoRewind {
        session_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backup_ref: Option<String>,
    },
    // Live Audit Trail
    ListAudit {
        bot_id: Option<Uuid>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default = "default_audit_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    // Skill & MCP Library
    ListLibrary,
    CreateLibraryItem {
        spec: CreateLibraryItemSpec,
    },
    DeleteLibraryItem {
        item_id: Uuid,
    },
    AssignLibraryItem {
        bot_id: Uuid,
        item_id: Uuid,
        assigned: bool,
    },
    /// Curated catalog of well-known MCP servers / skills and the onboarding recipe
    /// gallery, with availability evaluated on the daemon host.
    ListCatalog,
    /// Adds a curated catalog recipe to the library (idempotent: an existing item with
    /// the recipe id as name is left untouched). Replies with `Catalog`.
    AddCatalogRecipe {
        recipe_id: String,
    },
    ListBotLibrary {
        bot_id: Uuid,
    },
    // Multi-Host Tailscale Mesh + Live Remote Session Streaming
    ListHosts,
    AddHost {
        name: String,
        ws_url: String,
        tailscale_name: Option<String>,
    },
    RemoveHost {
        host_id: Uuid,
    },
    ListRemoteBots,
    SendRemoteMessage {
        host_name: String,
        bot_name: String,
        text: String,
    },
    RemoteListSessions {
        host_name: String,
        bot_id: Uuid,
    },
    RemoteSubscribe {
        host_name: String,
        session_id: Uuid,
        after_seq: i64,
        /// Tail window like `Subscribe::tail`, used when the peer pages its history too
        /// (an older peer ignores it and replays everything).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tail: Option<u32>,
    },
    /// `LoadOlderEvents` for a remote session streamed with `RemoteSubscribe` (answered
    /// with `RemoteOlderEvents`).
    RemoteLoadOlderEvents {
        host_name: String,
        session_id: Uuid,
        before_seq: i64,
        #[serde(default = "default_history_page")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        down_to_seq: Option<i64>,
    },
    RemoteSendMessage {
        host_name: String,
        session_id: Uuid,
        delivery_id: Uuid,
        text: String,
    },
    RemoteInterrupt {
        host_name: String,
        session_id: Uuid,
    },
    RemoteRespondPermission {
        host_name: String,
        session_id: Uuid,
        request_id: String,
        behavior: PermissionBehavior,
    },
    RemoteAnswerQuestion {
        host_name: String,
        session_id: Uuid,
        request_id: String,
        answers: std::collections::BTreeMap<String, String>,
    },
    GetQuotaStats,
    /// Fetches fresh usage limits from every engine that offers an official read call
    /// (Codex `account/rateLimits/read`, `agy usage`), then replies with `quota_stats`.
    RefreshEngineQuotas,
    // Goals (`/goal`) & Session Loops (`/loop`)
    SetGoal {
        session_id: Uuid,
        objective: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<GoalContract>", optional))]
        contract: GoalContract,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        subgoals: Vec<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        quality_gates: Vec<String>,
        #[serde(default = "default_goal_max_turns")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        max_turns: u32,
    },
    GoalAction {
        session_id: Uuid,
        action: GoalActionKind,
    },
    SetLoop {
        session_id: Uuid,
        prompt: String,
        #[serde(default)]
        interval_secs: Option<u64>,
        #[serde(default = "default_loop_max_ticks")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        max_ticks: u32,
    },
    LoopAction {
        session_id: Uuid,
        action: LoopActionKind,
    },
    // Multi-Agent Kanban Board
    ListKanban {
        #[serde(default)]
        board: Option<String>,
    },
    GetKanbanTask {
        task_id: Uuid,
    },
    CreateKanbanTask {
        #[serde(default)]
        board: Option<String>,
        title: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
        body: String,
        #[serde(default)]
        assignee_bot_id: Option<Uuid>,
        #[serde(default)]
        reviewer_bot_id: Option<Uuid>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<KanbanWorkspaceMode>", optional))]
        workspace_mode: KanbanWorkspaceMode,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Uuid>>", optional))]
        parent_ids: Vec<Uuid>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        goal_mode: bool,
        #[serde(default)]
        quality_gate_cmd: Option<String>,
    },
    UpdateKanbanTask {
        task_id: Uuid,
        #[serde(default)]
        status: Option<KanbanStatus>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        assignee_bot_id: Option<Option<Uuid>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        reviewer_bot_id: Option<Option<Uuid>>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        comment: Option<String>,
    },
    AddKanbanComment {
        task_id: Uuid,
        author: String,
        body: String,
    },
    /// Posts a human decision/reply onto a Kanban task and (when `resume` is true)
    /// unblocks the card and delivers the decision straight into the task's live session.
    ReplyKanbanTask {
        task_id: Uuid,
        message: String,
        #[serde(default = "default_true")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        resume: bool,
    },
    DeleteKanbanTask {
        task_id: Uuid,
    },
    DispatchKanban {
        #[serde(default)]
        board: Option<String>,
    },
    /// Operator review verdict on a task in `Review` (same effect as MCP `kanban_review_verdict`).
    KanbanReviewVerdict {
        task_id: Uuid,
        verdict: KanbanReviewVerdict,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        findings: Vec<String>,
        #[serde(default)]
        summary: Option<String>,
    },
    /// Pushes the task's worktree branch and opens its pull request now (ship pipeline).
    ShipKanbanTask {
        task_id: Uuid,
    },
    /// Polls the task's pull request checks right away instead of waiting for the next tick.
    RecheckKanbanCi {
        task_id: Uuid,
    },
    /// Adds a shipped task to the merge queue (merges once CI is green).
    MergeKanbanTask {
        task_id: Uuid,
    },
    GetKanbanBoardSettings {
        board: String,
    },
    SetKanbanBoardSettings {
        settings: KanbanBoardSettings,
    },
    /// Morning digest for one board/epic (`None` = every board with tasks).
    GetEpicReport {
        #[serde(default)]
        board: Option<String>,
    },
    /// Lists epic plans (open ones first). Replies with `kanban_plans`.
    ListKanbanPlans,
    /// Releases a board's planned tasks into the DAG.
    ApproveKanbanPlan {
        board: String,
    },
    /// Removes a board's planned tasks; feedback goes back to the architect to re-plan.
    RejectKanbanPlan {
        board: String,
        #[serde(default)]
        feedback: Option<String>,
    },
    // Power-User Session Commands (`/btw`, `/bg`, `/handoff`, `/save`) & `@`-ContextRef
    AskBtw {
        session_id: Uuid,
        question: String,
    },
    RunBackground {
        bot_id: Uuid,
        prompt: String,
        #[serde(default)]
        title: Option<String>,
    },
    HandoffSession {
        session_id: Uuid,
        target: HandoffTarget,
        #[serde(default)]
        chat_id: Option<String>,
    },
    ExportSession {
        session_id: Uuid,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<ExportFormat>", optional))]
        format: ExportFormat,
        #[serde(default = "default_true")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        redact_secrets: bool,
    },
    CompleteContextRef {
        session_id: Uuid,
        prefix: String,
    },
    /// Re-checks `config.toml` and returns every known configuration problem
    /// (answered with `ConfigIssues`).
    ListConfigIssues,
    /// Data retention and database maintenance state (answered with `MaintenanceStatus`).
    GetMaintenanceStatus,
    /// Runs database maintenance now (answered with `MaintenanceStatus` carrying the
    /// run's `report` once it finished).
    RunMaintenance {
        /// Only count what would be deleted.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        dry_run: bool,
        /// Also rewrite the whole database file (`VACUUM`) and switch it to incremental
        /// auto-vacuum. Blocks other database access while it runs.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        vacuum: bool,
    },
    // Event-Hooks & Outbound Webhooks
    ListHooks,
    UpsertHook {
        hook: HookConfig,
    },
    DeleteHook {
        id: String,
    },
    TestHook {
        id: String,
    },
    // Autonomous Coding: File-by-File Code Review, Inline Comments, PR & Epic DAG Planner
    WorktreeDiffFiles {
        session_id: Uuid,
    },
    /// Load the unsent diff review of a session (answered with `review_draft`).
    GetReviewDraft {
        session_id: Uuid,
    },
    /// Store the unsent diff review of a session (an empty draft deletes it). Every
    /// client gets the new draft as `review_draft`.
    SaveReviewDraft {
        session_id: Uuid,
        draft: ReviewDraft,
    },
    SubmitReviewComments {
        session_id: Uuid,
        #[serde(default)]
        task_id: Option<Uuid>,
        comments: Vec<DiffReviewComment>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
        summary: String,
    },
    OpenWorktreePr {
        session_id: Uuid,
        #[serde(default)]
        task_id: Option<Uuid>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: Option<String>,
    },
    PlanEpic {
        bot_id: Uuid,
        #[serde(default)]
        coder_bot_id: Option<Uuid>,
        #[serde(default)]
        reviewer_bot_id: Option<Uuid>,
        #[serde(default)]
        board: Option<String>,
        spec: String,
        /// Optional per-epic ship override stored as board settings.
        #[serde(default)]
        ship: Option<KanbanShipMode>,
        /// Optional per-epic merge-queue override stored as board settings.
        #[serde(default)]
        auto_merge: Option<bool>,
        /// Start the planned tasks without waiting for plan approval (stored as board settings).
        #[serde(default)]
        auto_approve: Option<bool>,
    },
    // Native Multi-Media AI Playbooks
    ListPlaybooks,
    InitPlaybook {
        name: String,
    },
    GetPlaybook {
        name: String,
    },
    ReadPlaybookDoc {
        playbook: String,
        rel_path: String,
    },
    SearchPlaybook {
        playbook: String,
        query: String,
        #[serde(default = "default_playbook_search_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        context: bool,
    },
    IngestPlaybookSource {
        playbook: String,
        target: String,
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        vision: Option<bool>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        text_only: bool,
        #[serde(default)]
        max_frames: Option<u32>,
    },
    AddPlaybookQueue {
        playbook: String,
        targets: Vec<String>,
    },
    RunPlaybookQueue {
        playbook: String,
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        synthesize_after: bool,
    },
    SynthesizePlaybook {
        playbook: String,
        #[serde(default)]
        topic: Option<String>,
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        min_guide_sources: Option<u32>,
    },
    ConsultPlaybook {
        playbook: String,
        question: String,
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        limit: Option<u32>,
    },
    ContributePlaybook {
        playbook: String,
        title: String,
        body: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        tags: Vec<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        stack: Vec<String>,
        #[serde(default)]
        skill_level: Option<String>,
    },
    // v0.4 Competitive Upgrades: Sandbox, Mesh Auth, Pairing, Portable Skills, Job Scratch, CI Contracts
    SetBotSandbox {
        bot_id: Uuid,
        mode: SandboxMode,
        #[serde(default)]
        image: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        network_none: bool,
    },
    ListBotSandboxes,
    SetHostAuth {
        host_id: Uuid,
        #[serde(default)]
        auth_token_env: Option<String>,
    },
    ListPairingCodes,
    /// Channel status view (`channel_statuses`).
    ListChannels,
    /// Sent by channel bridges whenever their platform connection changes.
    ReportChannelStatus {
        report: ChannelStatusReport,
    },
    /// Sends `text` (and optionally one file) to a connected channel now: `target` is a
    /// channel delivery target (`telegram`, `telegram:<chat_id>`, `slack:<channel>`, …;
    /// without a chat id the bridge's Inbox chats). Same rules as job `deliver_to`:
    /// explicit chats must be allowlisted. Answered with `channel_sent`.
    SendToChannel {
        target: String,
        text: String,
        /// Absolute path of a file on the daemon host to attach.
        #[serde(default)]
        file: Option<String>,
        /// Bot named as the sender (shown as `@bot`); omitted = Hespa.
        #[serde(default)]
        bot_id: Option<Uuid>,
    },
    /// Sent by channel bridges after handling a `channel_delivery`: the chats it went
    /// to, or why it went nowhere.
    ChannelDeliveryResult {
        id: Uuid,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        chats: Vec<String>,
        #[serde(default)]
        error: Option<String>,
    },
    CreatePairingCode {
        channel: ChannelKind,
        external_id: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
        display_name: String,
    },
    ApprovePairingCode {
        code: String,
    },
    RejectPairingCode {
        code: String,
    },
    /// The chats of `channel` paired with sessions, oldest first (answered with
    /// `channel_chats`). Channel bridges read it when they connect, so replies of a
    /// session reach its chat across daemon restarts.
    ListChannelChats {
        channel: ChannelKind,
    },
    /// Lists cross-channel identity links (answered with `IdentityLinks`).
    ListIdentityLinks,
    /// Links identities into one group (existing groups of any of them are merged).
    LinkIdentities {
        identities: Vec<IdentityRef>,
    },
    /// Removes one identity from its group (a group left with one member is deleted).
    UnlinkIdentity {
        identity: IdentityRef,
    },
    /// Sent by a channel bridge when a queued outbound message exhausted its retry window;
    /// the daemon records it as an Inbox entry so the operator learns about the loss.
    ReportOutboundDeadLetter {
        channel: ChannelKind,
        /// Channel-specific chat/channel id the message was addressed to.
        target: String,
        /// Bridge default bot name, used to file the Inbox entry (falls back to any bot).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot: Option<String>,
        /// Truncated preview of the undelivered text.
        preview: String,
        /// Last delivery error.
        error: String,
        attempts: u32,
        first_failed_at: DateTime<Utc>,
    },
    InstallLibrarySkill {
        source_url: String,
        #[serde(default)]
        pinned_sha: Option<String>,
    },
    CurateLibraryItem {
        item_id: Uuid,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default)]
        archived: Option<bool>,
    },
    ListLibraryMeta,
    GetJobScratch {
        job_id: Uuid,
    },
    UpdateJobScratch {
        job_id: Uuid,
        scratch: String,
    },
    SetKanbanContract {
        task_id: Uuid,
        /// Optional GitHub `OWNER/REPO` whose branch-protection CI checks must pass before `done`.
        #[serde(default)]
        completion_contract: Option<String>,
    },
    ListKanbanContracts,
    // Scientific Recursive Self-Improvement (Layer A: ACE/GEPA/Memento + Layer B: DGM/HGM/SICA)
    ListEvolution,
    MineFriction {
        #[serde(default)]
        bot_id: Option<Uuid>,
    },
    EvolveBot {
        bot_id: Uuid,
    },
    PromoteEvolutionCandidate {
        candidate_id: Uuid,
    },
    RejectEvolutionCandidate {
        candidate_id: Uuid,
    },
    RollbackEvolutionCandidate {
        candidate_id: Uuid,
    },
    CreateEvolutionCampaign {
        spec: CreateEvolutionCampaignSpec,
    },
    StepEvolutionCampaign {
        campaign_id: Uuid,
    },
    DeleteEvolutionCampaign {
        campaign_id: Uuid,
    },
    DiscardEvolutionVariant {
        variant_id: Uuid,
    },
    GetAutoConfirm,
    SetAutoConfirm {
        memory: bool,
        evolution: bool,
    },
    /// Consistent online snapshot of `hespa.db` and `memory.db` (SQLite `VACUUM INTO`)
    /// into a fresh daemon-chosen directory under `<data_dir>/backups/`. Replies with
    /// `databases_backed_up` (used by `hespa backup` while the daemon runs).
    BackupDatabases,
    // Self-Update
    /// Check GitHub Releases for a newer version now (replies with `update_status`).
    CheckForUpdate,
    /// Apply the latest release now: download if needed, wait until idle, restart.
    ApplyUpdate,
    /// Enable or disable automatic updates (persisted as `[update] auto` in config.toml).
    SetAutoUpdate {
        enabled: bool,
    },
    /// Dismiss the "what's new" notice (clears `just_updated`).
    AckUpdateNotes,
    // Remote access (Web PWA devices, pairing, phone notifications)
    /// Create a one-time pairing code for another device (replies with `pairing_created`).
    CreatePairing {
        /// Code lifetime in seconds (default 300, at most 900).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_secs: Option<u64>,
    },
    /// List signed-in Web PWA devices (replies with `web_sessions`).
    ListWebSessions,
    /// Sign out one Web PWA device (`id` from `web_sessions`, or `"all"`); removes its
    /// push subscriptions and replies with `web_sessions`.
    RevokeWebSession {
        id: String,
    },
    /// Send a test notification through every configured channel (replies with
    /// `test_notification_sent`). `priority` tests how that priority is delivered
    /// (quiet hours included); default: normal.
    SendTestNotification {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<NotifyPriority>,
    },
    // "What needs me?" cockpit
    /// Lists everything waiting for a human (replies with `needs_you`). With
    /// `include_remote`, registered mesh hosts are queried too (best effort).
    ListNeedsYou {
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        include_remote: bool,
    },
    /// Answers or acknowledges one Needs-You item (replies with `needs_you_acted`).
    /// `host` routes the action to the mesh peer that owns the item.
    NeedsYouAct {
        item_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
        action: NeedsYouAction,
    },
    /// Live overview of running turns, goals, loops, jobs, Kanban cards and background
    /// tasks (replies with `mission_control`).
    ListRunning,
    /// Resumes or cancels a run waiting for a rate-limit reset (replies with
    /// `park_acted`).
    ParkAct {
        session_id: Uuid,
        action: ParkAction,
    },

    // Hub (`@bot@host`, peer tokens, bridge ownership)
    /// Hub view: `@bot@host` requests, peers, their unread Inbox items, bridge claims and
    /// peer tokens (replies with `hub_overview`). Without `include_remote`, peers are not
    /// contacted.
    HubOverview {
        #[serde(default)]
        include_remote: bool,
    },
    /// Sends `text` to `target` (`bot@host`) through the hub (replies with
    /// `hub_request_updated`). The reply goes to `origin` (default: the Inbox).
    HubSend {
        target: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<DeliveryTarget>,
    },
    /// Gives up on an open `@bot@host` request (replies with `hub_request_updated`). The
    /// request fails as cancelled and is no longer polled; a peer that already started
    /// the turn may still finish it.
    HubCancel {
        correlation_id: Uuid,
    },
    /// Peer → peer: run a message on a bot's Main session (replies with `hub_submitted`).
    HubSubmit {
        submission: HubSubmission,
    },
    /// Peer → peer: state of earlier submissions (replies with `hub_replies`).
    HubPoll {
        correlation_ids: Vec<Uuid>,
    },
    /// Channel bridge claims of this daemon (replies with `bridge_claims`).
    ListBridgeClaims,
    /// Lists peer tokens (replies with `peer_tokens`).
    ListPeerTokens,
    /// Creates a peer token (replies with `peer_token_created`; the secret is shown once).
    CreatePeerToken {
        name: String,
        scopes: Vec<PeerScope>,
    },
    /// Revokes a peer token by id, or `"all"` (replies with `peer_tokens`).
    RevokePeerToken {
        id: String,
    },
}

pub(super) const fn default_playbook_search_limit() -> u32 {
    10
}

pub(super) const fn default_history_page() -> u32 {
    DEFAULT_HISTORY_PAGE
}

pub(super) const fn default_history_around() -> u32 {
    DEFAULT_HISTORY_AROUND
}

pub(super) const fn default_search_limit() -> u32 {
    25
}

pub(super) const fn default_memory_limit() -> u32 {
    50
}

pub(super) const fn default_recall_limit() -> u32 {
    10
}

pub(super) const fn default_job_runs_limit() -> u32 {
    30
}

pub(super) const fn default_audit_limit() -> u32 {
    100
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    HelloAck {
        protocol_version: u32,
        min_protocol_version: u32,
        daemon_version: String,
        claude_version: Option<String>,
        host_name: String,
        #[serde(default)]
        engines: Vec<EngineAvailability>,
        #[serde(default)]
        active_goals: Vec<SessionGoal>,
        #[serde(default)]
        active_loops: Vec<SessionLoop>,
        #[serde(default)]
        kanban_open_count: usize,
        #[serde(default)]
        hooks_count: usize,
        /// Problems in `config.toml`, `.hespa.toml` files and stored bot settings
        /// (unknown keys, newer `config_version`, unreadable values).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        config_issues: Vec<ConfigIssue>,
        /// Daemon capabilities (e.g. [`crate::FEATURE_REQUEST_IDS`]).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        features: Vec<String>,
    },
    /// Direct answer to a [`ClientFrame::Request`]: the frame the request produced, tagged
    /// with its id. Broadcasts the request caused still arrive untagged.
    Reply {
        request_id: String,
        frame: Box<ServerFrame>,
    },
    /// Ends every [`ClientFrame::Request`]: its replies and the broadcasts it caused arrived
    /// before this frame. A request that changed something without a direct answer is
    /// confirmed by those broadcasts.
    RequestDone {
        request_id: String,
    },
    Pong,
    Bots {
        bots: Vec<Bot>,
    },
    BotCreated {
        bot: Bot,
        main_session: Session,
    },
    BotUpdated {
        bot: Bot,
        /// Set when the update touched the bot's persona files (persona edit or engine
        /// switch): which files got the persona and which were left alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persona_sync: Option<PersonaSyncReport>,
    },
    BotDeleted {
        bot_id: Uuid,
    },
    /// Models of an OpenAI-compatible endpoint (reply to `list_endpoint_models`), sorted
    /// by id. `error` is set when the endpoint could not be reached or returned no list.
    EndpointModels {
        base_url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_id: Option<Uuid>,
        #[serde(default)]
        models: Vec<EndpointModelInfo>,
        /// Served from the daemon's short-lived cache.
        #[serde(default)]
        cached: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Sessions {
        bot_id: Uuid,
        sessions: Vec<Session>,
    },
    SessionUpdated {
        session: Session,
    },
    SessionDeleted {
        bot_id: Uuid,
        session_id: Uuid,
    },
    Replay {
        session_id: Uuid,
        events: Vec<SessionEvent>,
        pending_permissions: Vec<PendingPermission>,
        /// Set when the subscribe asked for a `tail` window.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<ReplayWindow>,
    },
    /// A page of older history (answer to `LoadOlderEvents`), ascending by `seq`.
    OlderEvents {
        session_id: Uuid,
        before_seq: i64,
        events: Vec<SessionEvent>,
        /// Even older events exist before the first one in `events`.
        has_older: bool,
    },
    /// A page of newer history (answer to `LoadNewerEvents`), ascending by `seq`.
    NewerEvents {
        session_id: Uuid,
        after_seq: i64,
        events: Vec<SessionEvent>,
        /// Even newer events exist after the last one in `events`; without them the
        /// page reached the live tail.
        has_newer: bool,
    },
    /// A window around `seq` (answer to `LoadEventsAround`), ascending by `seq`. It
    /// replaces whatever the client loaded of the session.
    EventsAround {
        session_id: Uuid,
        seq: i64,
        events: Vec<SessionEvent>,
        /// Lowest seq in `events`, or `seq` when it is empty.
        start_seq: i64,
        has_older: bool,
        /// Newer events exist after the window: live events are not contiguous with it
        /// until `LoadNewerEvents` pages reach the tail.
        has_newer: bool,
        /// The latest `session_init` before the window (model, slash commands).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        context: Vec<SessionEvent>,
    },
    Event {
        event: SessionEvent,
    },
    SearchResults {
        query: String,
        hits: Vec<SearchHit>,
    },
    Jobs {
        jobs: Vec<Job>,
    },
    JobUpdated {
        job: Job,
    },
    JobDeleted {
        job_id: Uuid,
    },
    JobRuns {
        #[serde(default)]
        job_id: Option<Uuid>,
        runs: Vec<JobRun>,
    },
    JobRunUpdated {
        run: JobRun,
    },
    Postfach {
        items: Vec<PostfachItem>,
    },
    PostfachAdded {
        item: PostfachItem,
        /// `false` = record only: channel bridges do not push this item.
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        push: bool,
        /// Notification priority of the item (channel bridges badge high / urgent).
        #[serde(default, skip_serializing_if = "is_default_priority")]
        priority: NotifyPriority,
    },
    /// Targeted job output for one messaging channel (only for clients announcing
    /// [`FEATURE_CHANNEL_DELIVERY`]).
    ChannelDelivery {
        delivery: ChannelDelivery,
    },
    /// Result of `send_to_channel`.
    ChannelSent {
        report: ChannelSendReport,
    },
    /// Every channel bridge with its live status (reply to `list_channels`; pushed on
    /// change to clients announcing [`FEATURE_CHANNEL_STATUS`]).
    ChannelStatuses {
        channels: Vec<ChannelStatus>,
    },
    Proposals {
        proposals: Vec<UserCoreProposal>,
    },
    ProposalUpdated {
        proposal: UserCoreProposal,
    },
    KnowledgeList {
        docs: Vec<KnowledgeDoc>,
    },
    KnowledgeSearchResults {
        query: String,
        hits: Vec<KnowledgeHit>,
    },
    KnowledgeDocument {
        doc: KnowledgeDoc,
    },
    // Bi-Temporal ACT-R Cognitive Memory
    MemoryList {
        facts: Vec<MemoryFact>,
        stats: MemoryStats,
    },
    MemoryRecalled {
        query: String,
        hits: Vec<RecalledFact>,
    },
    MemoryUpdated {
        fact: MemoryFact,
    },
    MemoryHistoryResult {
        subject: String,
        facts: Vec<MemoryFact>,
    },
    MemoryExported {
        export: MemoryExport,
    },
    /// Facts that were permanently deleted (broadcast to every client).
    MemoryForgotten {
        fact_ids: Vec<Uuid>,
    },
    MemoryReview {
        report: MemoryReviewReport,
    },
    MemoryCompacted {
        report: MemoryCompaction,
    },
    // War-Rooms
    Rooms {
        rooms: Vec<Room>,
    },
    RoomUpdated {
        room: Room,
    },
    RoomDeleted {
        room_id: Uuid,
    },
    RoomMessages {
        room_id: Uuid,
        messages: Vec<RoomMessage>,
    },
    RoomMessageAdded {
        message: RoomMessage,
    },
    // Git Worktree & Checkpoints
    WorktreeActionResult {
        session_id: Uuid,
        action: WorktreeActionKind,
        output: String,
    },
    Checkpoints {
        session_id: Uuid,
        checkpoints: Vec<Checkpoint>,
    },
    RewindResult {
        session_id: Uuid,
        checkpoint_id: Uuid,
        message: String,
        /// Ref of the pre-rewind snapshot; send it as `undo_rewind.backup_ref` to undo.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        undo_ref: Option<String>,
    },
    /// What restoring `checkpoint_id` changes in `workspace`: per file, the diff from the
    /// current contents to the checkpoint's. Untracked files are left alone by a restore.
    RewindPreview {
        session_id: Uuid,
        checkpoint_id: Uuid,
        workspace: String,
        files: Vec<WorktreeDiffFile>,
    },
    RewindUndone {
        session_id: Uuid,
        message: String,
    },
    /// The unsent diff review of a session (reply to `get_review_draft`, and broadcast
    /// whenever it is saved or cleared; an empty draft means none).
    ReviewDraft {
        session_id: Uuid,
        draft: ReviewDraft,
    },
    // Live Audit Trail
    AuditLog {
        entries: Vec<AuditEntry>,
    },
    // Library
    Library {
        items: Vec<LibraryItem>,
    },
    Catalog {
        entries: Vec<CatalogEntry>,
        #[serde(default)]
        gallery: Vec<GalleryEntry>,
    },
    BotLibrary {
        bot_id: Uuid,
        item_ids: Vec<Uuid>,
    },
    // Multi-Host + Live Remote Streaming
    Hosts {
        hosts: Vec<HostNode>,
    },
    RemoteBots {
        hosts: Vec<RemoteHostState>,
    },
    RemoteSessions {
        host_name: String,
        bot_id: Uuid,
        sessions: Vec<Session>,
    },
    RemoteReplay {
        host_name: String,
        session_id: Uuid,
        events: Vec<SessionEvent>,
        pending_permissions: Vec<PendingPermission>,
        /// Set when the peer answered `RemoteSubscribe::tail` with a window.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<ReplayWindow>,
    },
    /// A page of older remote history (answer to `RemoteLoadOlderEvents`).
    RemoteOlderEvents {
        host_name: String,
        session_id: Uuid,
        before_seq: i64,
        events: Vec<SessionEvent>,
        has_older: bool,
    },
    RemoteEvent {
        host_name: String,
        event: SessionEvent,
    },
    QuotaStats {
        stats: QuotaStats,
    },
    // Goals & Session Loops
    GoalUpdated {
        session_id: Uuid,
        goal: Option<SessionGoal>,
    },
    LoopUpdated {
        session_id: Uuid,
        session_loop: Option<SessionLoop>,
    },
    // Multi-Agent Kanban Board
    KanbanBoard {
        board: String,
        tasks: Vec<KanbanTask>,
    },
    KanbanTaskDetail {
        task: KanbanTask,
        comments: Vec<KanbanComment>,
    },
    KanbanTaskUpdated {
        task: KanbanTask,
    },
    KanbanTaskDeleted {
        task_id: Uuid,
    },
    // Power-User Session Commands & `@`-ContextRef
    BtwReply {
        session_id: Uuid,
        question: String,
        answer: String,
        #[serde(default)]
        error: Option<String>,
    },
    BackgroundStarted {
        session: Session,
    },
    HandoffResult {
        session_id: Uuid,
        target: HandoffTarget,
        ok: bool,
        detail: String,
    },
    SessionExported {
        session_id: Uuid,
        format: ExportFormat,
        filename: String,
        content: String,
        #[serde(default)]
        redacted_count: usize,
    },
    ContextRefCompletions {
        prefix: String,
        items: Vec<ContextRefSuggestion>,
    },
    // Event-Hooks & Outbound Webhooks
    HooksList {
        hooks: Vec<HookConfig>,
    },
    /// Configuration problems (`config.toml`, `.hespa.toml`, stored bot / job / hook settings).
    ConfigIssues {
        issues: Vec<ConfigIssue>,
    },
    /// Data retention and database maintenance state.
    MaintenanceStatus {
        status: MaintenanceStatus,
    },
    HookTested {
        id: String,
        ok: bool,
        detail: String,
    },
    // Autonomous Coding: File-by-File Review, PR & Epic DAG Planner
    WorktreeDiffFiles {
        session_id: Uuid,
        branch: String,
        base_branch: String,
        files: Vec<WorktreeDiffFile>,
        #[serde(default)]
        pr_url: Option<String>,
    },
    WorktreePrOpened {
        session_id: Uuid,
        #[serde(default)]
        task_id: Option<Uuid>,
        pr_url: String,
        output: String,
    },
    EpicPlanned {
        session: Session,
        board: String,
    },
    // Native Multi-Media AI Playbooks
    PlaybooksList {
        playbooks: Vec<PlaybookSummary>,
        capabilities: PlaybookCapabilities,
    },
    PlaybookDetail {
        summary: PlaybookSummary,
        handbook_md: String,
        guides: Vec<PlaybookGuideSummary>,
        observations: Vec<PlaybookObservationSummary>,
        queue_lines: Vec<String>,
    },
    PlaybookDoc {
        playbook: String,
        rel_path: String,
        content: String,
    },
    PlaybookSearchResults {
        playbook: String,
        query: String,
        hits: Vec<PlaybookSearchHit>,
    },
    PlaybookIngestProgress {
        progress: PlaybookIngestProgress,
    },
    PlaybookConsultResult {
        playbook: String,
        question: String,
        answer: String,
        citations: Vec<PlaybookSearchHit>,
    },
    // v0.4 Competitive Upgrades
    BotSandboxes {
        sandboxes: Vec<BotSandboxConfig>,
    },
    HostAuthUpdated {
        host_id: Uuid,
        auth_token_env: Option<String>,
    },
    PairingCodes {
        codes: Vec<ChannelPairingCode>,
    },
    /// Reply to `list_channel_chats`: the chats of `channel` paired with sessions,
    /// oldest first.
    ChannelChats {
        channel: ChannelKind,
        chats: Vec<ChannelSessionChat>,
    },
    /// All identity link groups (reply to `ListIdentityLinks`; broadcast after changes).
    IdentityLinks {
        groups: Vec<IdentityGroup>,
    },
    /// A session was handed off to a chat (`/handoff`): the chat now routes to the session
    /// and receives its replies. Broadcast to every client (channel bridges act on it).
    ChatRetargeted {
        channel: ChannelKind,
        chat_id: String,
        bot_id: Uuid,
        session_id: Uuid,
    },
    PairingResolved {
        code: String,
        approved: bool,
        channel: ChannelKind,
        external_id: String,
        /// `true` when the daemon saved the approved id into the `config.toml` allowlist.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        persisted: bool,
        /// Why the approved id could not be saved to `config.toml` (approval still applies
        /// to running bridges until the next restart).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persist_error: Option<String>,
    },
    LibraryMeta {
        items: Vec<LibraryItemMeta>,
    },
    JobScratch {
        job_id: Uuid,
        scratch: String,
    },
    KanbanContracts {
        contracts: Vec<(Uuid, String)>,
    },
    KanbanBoardSettings {
        settings: KanbanBoardSettings,
    },
    EpicReport {
        report: EpicReport,
    },
    /// Epic plans (reply to `list_kanban_plans`, also broadcast when a plan changes).
    KanbanPlans {
        plans: Vec<KanbanPlan>,
    },
    /// Reply to `backup_databases`: absolute snapshot directory and the database files in it.
    DatabasesBackedUp {
        dir: String,
        files: Vec<String>,
    },
    // Scientific Recursive Self-Improvement (Layer A + Layer B)
    EvolutionSnapshot {
        episodes: Vec<FrictionEpisode>,
        candidates: Vec<EvolutionCandidate>,
        campaigns: Vec<EvolutionCampaign>,
        variants: Vec<EvolutionVariant>,
        summary: EvolutionSummary,
    },
    EvolutionCandidateUpdated {
        candidate: EvolutionCandidate,
    },
    EvolutionVariantUpdated {
        variant: EvolutionVariant,
    },
    EvolutionSummaryUpdated {
        summary: EvolutionSummary,
    },
    AutoConfirmSettings {
        memory: bool,
        evolution: bool,
    },
    /// Self-update state; sent right after `hello_ack` and broadcast on every change.
    UpdateStatus {
        status: UpdateStatus,
    },
    /// Reply to `create_pairing`.
    PairingCreated {
        pairing: PairingInfo,
    },
    /// Reply to `list_web_sessions` / `revoke_web_session`.
    WebSessions {
        sessions: Vec<WebSessionInfo>,
        #[serde(default)]
        notify: RemoteNotifyStatus,
    },
    /// Reply to `send_test_notification`: channels the test was handed to.
    TestNotificationSent {
        channels: Vec<String>,
    },
    /// Reply to `list_needs_you`.
    NeedsYou {
        snapshot: NeedsYouSnapshot,
    },
    /// Fresh local Needs-You queue, pushed whenever it changes. Only sent to clients
    /// advertising [`FEATURE_NEEDS_YOU`]; it never carries remote items (merge with
    /// [`NeedsYouSnapshot::merge_local`]).
    NeedsYouUpdated {
        snapshot: NeedsYouSnapshot,
    },
    /// Reply to `needs_you_act`.
    NeedsYouActed {
        item_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
        #[serde(default)]
        detail: String,
    },
    /// Reply to `list_running`.
    MissionControl {
        snapshot: MissionSnapshot,
    },
    /// Reply to `park_act`.
    ParkActed {
        session_id: Uuid,
        action: ParkAction,
        #[serde(default)]
        detail: String,
    },
    /// Reply to `hub_overview`.
    HubOverview {
        overview: HubOverview,
    },
    /// Reply to `hub_send`, and pushed whenever a request changes (only to clients
    /// advertising [`FEATURE_HUB`]).
    HubRequestUpdated {
        request: HubRequest,
    },
    /// Reply to `hub_submit`.
    HubSubmitted {
        correlation_id: Uuid,
    },
    /// Reply to `hub_poll`.
    HubReplies {
        replies: Vec<HubReply>,
    },
    /// Reply to `list_bridge_claims`.
    BridgeClaims {
        claims: Vec<BridgeClaim>,
    },
    /// Reply to `list_peer_tokens` / `revoke_peer_token`.
    PeerTokens {
        tokens: Vec<PeerTokenInfo>,
    },
    /// Reply to `create_peer_token`: `secret` is the only copy of the token.
    PeerTokenCreated {
        token: PeerTokenInfo,
        secret: String,
    },
    Error {
        code: String,
        message: String,
    },
}
