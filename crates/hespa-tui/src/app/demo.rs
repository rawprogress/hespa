//! Offline demo fixture data showcasing all Hespa v0.3 TUI workflows.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hespa_proto::{
    AcpPresetInfo, Attachment, AuditEntry, AuthMode, Bot, BotCostSummary, BotSandboxConfig,
    ChannelKind, ChannelPairingCode, Checkpoint, ContextUsage, DEFAULT_KANBAN_BOARD,
    DeliverableFile, DeliverableKind, DeliveryTarget, EngineAvailability, EngineKind,
    EngineModelInfo, EngineQuota, EpistemicState, EventPayload, EvolutionArtifactKind,
    EvolutionCampaign, EvolutionCampaignStatus, EvolutionCandidate, EvolutionCandidateStatus,
    EvolutionVariant, EvolutionVariantStatus, FrictionEpisode, FrictionKind, GateStage,
    GoalContract, GoalStatus, HookAction, HookConfig, HookEvent, HostNode, Job, JobAction,
    JobDelivery, JobKind, JobRun, JobRunOutcome, JobTarget, KanbanBoardSettings, KanbanCiBatch,
    KanbanCiRun, KanbanCiState, KanbanComment, KanbanMergeState, KanbanPlan, KanbanPlanStatus,
    KanbanPrFeedback, KanbanPrFeedbackKind, KanbanShipMode, KanbanShipState, KanbanStatus,
    KanbanTask, KanbanWorkspaceMode, KnowledgeDoc, KnowledgeSource, LibraryItem, LibraryItemKind,
    LibraryItemMeta, MemoryFact, MemoryStats, ParetoStatus, ParkKind, PendingPermission,
    PermissionMode, PostfachItem, ProposalStatus, QualityGate, QuotaPolicy, QuotaSource,
    QuotaStats, QuotaStatus, QuotaWindow, RateLimitStatus, ReasoningEffort, RemoteHostState, Room,
    RoomMessage, SandboxMode, Session, SessionEvent, SessionGoal, SessionKind, SessionPark,
    SessionStatus, TaskListItem, TaskListStatus, TaskUsage, TurnUsage, UserCoreProposal,
};
use serde_json::json;
use uuid::Uuid;

use super::{AppState, RunningTask, SessionTasks};

impl AppState {
    /// Populates realistic offline demo data to showcase all v0.3 TUI capabilities.
    /// Detected ACP agent presets shown by demo mode (two installed, two missing).
    fn demo_acp_presets() -> Vec<AcpPresetInfo> {
        let preset =
            |name: &str, display: &str, args: &[&str], version: Option<&str>| AcpPresetInfo {
                name: name.to_owned(),
                display_name: display.to_owned(),
                command: name.to_owned(),
                args: args.iter().map(|a| (*a).to_owned()).collect(),
                available: version.is_some(),
                version: version.map(str::to_owned),
            };
        vec![
            preset("gemini", "Gemini CLI", &["--acp"], None),
            preset("agy", "Antigravity CLI", &["acp"], Some("1.5.27")),
            preset("opencode", "opencode", &["acp"], Some("1.2.10")),
            preset("goose", "Goose", &["acp"], None),
        ]
    }

    pub(super) fn populate_demo(&mut self) {
        self.claude_version = Some("2.1.336".to_owned());
        self.update_status = Some(Self::demo_update_status());
        self.web_sessions = Self::demo_web_sessions();
        self.identity_groups = Self::demo_identity_groups();
        self.remote_notify = Some(Self::demo_remote_notify());
        self.channel_statuses = Self::demo_channel_statuses();
        self.channel_statuses_loaded = true;
        self.host_name = hespa_proto::DEMO_HOST_NAME.to_owned();
        self.hub = Some(Self::demo_hub_overview(&self.host_name));
        self.active_model = Some("claude-opus-5-5".to_owned());
        self.engines = vec![
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::ClaudeCode,
                available: true,
                version: Some("2.1.336".to_owned()),
                logged_in: true,
                models: vec![
                    EngineModelInfo {
                        id: "opus".to_owned(),
                        display_name: "Opus".to_owned(),
                    },
                    EngineModelInfo {
                        id: "sonnet".to_owned(),
                        display_name: "Sonnet".to_owned(),
                    },
                    EngineModelInfo {
                        id: "haiku".to_owned(),
                        display_name: "Haiku".to_owned(),
                    },
                    EngineModelInfo {
                        id: "claude-opus-5-5".to_owned(),
                        display_name: "Claude Opus 5.5".to_owned(),
                    },
                    EngineModelInfo {
                        id: "claude-sonnet-4-6".to_owned(),
                        display_name: "Claude Sonnet 4.6".to_owned(),
                    },
                    EngineModelInfo {
                        id: "claude-haiku-4-5".to_owned(),
                        display_name: "Claude Haiku 4.5".to_owned(),
                    },
                ],
            },
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::Codex,
                available: true,
                version: Some("0.41.0".to_owned()),
                logged_in: true,
                models: vec![
                    EngineModelInfo {
                        id: "gpt-5.4".to_owned(),
                        display_name: "GPT-5.4".to_owned(),
                    },
                    EngineModelInfo {
                        id: "gpt-5.3-codex".to_owned(),
                        display_name: "GPT-5.3 Codex".to_owned(),
                    },
                    EngineModelInfo {
                        id: "gpt-5.3-codex-spark".to_owned(),
                        display_name: "GPT-5.3 Codex Spark".to_owned(),
                    },
                ],
            },
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::Antigravity,
                available: true,
                version: Some("1.5.25".to_owned()),
                logged_in: true,
                models: vec![
                    EngineModelInfo {
                        id: "gemini-4-neon-high".to_owned(),
                        display_name: "Gemini 4 Neon (High)".to_owned(),
                    },
                    EngineModelInfo {
                        id: "gemini-3-flash".to_owned(),
                        display_name: "Gemini 3 Flash".to_owned(),
                    },
                    EngineModelInfo {
                        id: "claude-opus-4-6-thinking".to_owned(),
                        display_name: "Claude Opus 4.6 (Thinking)".to_owned(),
                    },
                ],
            },
            EngineAvailability {
                acp_presets: Self::demo_acp_presets(),
                engine: EngineKind::Acp,
                available: true,
                version: Some("ACP v1".to_owned()),
                logged_in: true,
                models: Vec::new(),
            },
        ];
        self.last_rate_limit = Some(RateLimitStatus {
            status: "allowed".to_owned(),
            rate_limit_type: Some("seven_day".to_owned()),
            utilization: Some(0.24),
            resets_at: None,
            ..Default::default()
        });

        let now = Utc::now();
        let bot1_id = Uuid::new_v4();
        let bot2_id = Uuid::new_v4();
        let bot3_id = Uuid::new_v4();

        self.bots = vec![
            Bot {
                acp: None,
                id: bot1_id,
                name: "architect".to_owned(),
                engine: EngineKind::ClaudeCode,
                model: Some("claude-opus-5-5".to_owned()),
                effort: ReasoningEffort::High,
                auth_mode: AuthMode::Subscription,
                workspace_path: "~/hespa/bots/architect".to_owned(),
                persona: "Principal Rust systems engineer".to_owned(),
                permissions: PermissionMode::Manual,
                created_at: now,
                isolated_profile: None,
            },
            Bot {
                acp: None,
                id: bot2_id,
                name: "ops".to_owned(),
                engine: EngineKind::Codex,
                model: Some("gpt-5.4".to_owned()),
                effort: ReasoningEffort::Medium,
                auth_mode: AuthMode::Subscription,
                workspace_path: "~/hespa/bots/ops".to_owned(),
                persona: "Infrastructure & Tailscale specialist".to_owned(),
                permissions: PermissionMode::BypassPermissions,
                created_at: now,
                isolated_profile: None,
            },
            Bot {
                acp: None,
                id: bot3_id,
                name: "research".to_owned(),
                engine: EngineKind::Antigravity,
                model: Some("gemini-4-neon-high".to_owned()),
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                workspace_path: "~/hespa/bots/research".to_owned(),
                persona: "Deep code & paper analyst".to_owned(),
                permissions: PermissionMode::BypassPermissions,
                created_at: now,
                isolated_profile: Some(true),
            },
        ];
        // An Agent Client Protocol bot (opencode preset) next to the native engines.
        let bot4_id = Uuid::new_v4();
        self.bots.push(Bot {
            acp: Some(hespa_proto::AcpAgentConfig::from_preset("opencode")),
            id: bot4_id,
            name: "coder".to_owned(),
            engine: EngineKind::Acp,
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            workspace_path: "~/hespa/bots/coder".to_owned(),
            persona: "Pragmatic refactoring partner".to_owned(),
            permissions: PermissionMode::Manual,
            created_at: now,
            isolated_profile: None,
        });
        self.sessions_by_bot.insert(
            bot4_id,
            vec![Session {
                context: None,
                id: Uuid::new_v4(),
                bot_id: bot4_id,
                kind: SessionKind::Main,
                engine_session_id: Uuid::new_v4(),
                title: "Main".to_owned(),
                status: SessionStatus::Idle,
                parent_id: None,
                worktree_path: None,
                unread_count: 0,
                parked: None,
                last_seq: 0,
                pinned: false,
                archived: false,
                created_at: now,
                updated_at: now,
            }],
        );

        // An OpenAI-compatible endpoint bot (OpenCode against a local server).
        let bot5_id = Uuid::new_v4();
        self.bots.push(Bot {
            acp: Some(hespa_proto::endpoint_acp_config()),
            id: bot5_id,
            name: "local".to_owned(),
            engine: EngineKind::Acp,
            model: Some("demo-coder-large".to_owned()),
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::CustomEndpoint {
                base_url: "http://localhost:11434/v1".to_owned(),
                api_key_env: String::new(),
            },
            workspace_path: "~/hespa/bots/local".to_owned(),
            persona: "Offline helper on a local model".to_owned(),
            permissions: PermissionMode::BypassPermissions,
            created_at: now,
            isolated_profile: None,
        });
        self.sessions_by_bot.insert(
            bot5_id,
            vec![Session {
                context: None,
                id: Uuid::new_v4(),
                bot_id: bot5_id,
                kind: SessionKind::Main,
                engine_session_id: Uuid::new_v4(),
                title: "Main".to_owned(),
                status: SessionStatus::Idle,
                parent_id: None,
                worktree_path: None,
                unread_count: 0,
                parked: None,
                last_seq: 0,
                pinned: false,
                archived: false,
                created_at: now,
                updated_at: now,
            }],
        );

        let main1 = Uuid::new_v4();
        let thread1 = Uuid::new_v4();
        let tasks_thread = Uuid::new_v4();
        let main2 = Uuid::new_v4();
        let main3 = Uuid::new_v4();

        self.sessions_by_bot.insert(
            bot1_id,
            vec![
                Session {
                    context: Some(ContextUsage {
                        used_tokens: 29_480,
                        window_tokens: 200_000,
                    }),
                    id: main1,
                    bot_id: bot1_id,
                    kind: SessionKind::Main,
                    engine_session_id: Uuid::new_v4(),
                    title: "Main".to_owned(),
                    status: SessionStatus::WaitingPermission,
                    parent_id: None,
                    worktree_path: None,
                    unread_count: 0,
                    parked: None,
                    last_seq: 9,
                    pinned: false,
                    archived: false,
                    created_at: now,
                    updated_at: now,
                },
                Session {
                    context: None,
                    id: thread1,
                    bot_id: bot1_id,
                    kind: SessionKind::Thread,
                    engine_session_id: Uuid::new_v4(),
                    title: "sqlite-fts5-bench".to_owned(),
                    status: SessionStatus::Done,
                    parent_id: Some(main1),
                    worktree_path: Some("~/hespa/worktrees/sqlite-fts5-bench".to_owned()),
                    unread_count: 1,
                    parked: None,
                    last_seq: 1,
                    pinned: false,
                    archived: false,
                    created_at: now,
                    updated_at: now,
                },
                Session {
                    context: None,
                    id: tasks_thread,
                    bot_id: bot1_id,
                    kind: SessionKind::Thread,
                    engine_session_id: Uuid::new_v4(),
                    title: "ws-auth-audit".to_owned(),
                    status: SessionStatus::Idle,
                    parent_id: Some(main1),
                    worktree_path: None,
                    unread_count: 0,
                    // Autopilot: this unattended run sits out an engine usage limit.
                    parked: Some(SessionPark {
                        kind: ParkKind::RateLimit,
                        until: now + ChronoDuration::minutes(47),
                        reason: "five_hour usage limit reached".to_owned(),
                    }),
                    last_seq: 27,
                    pinned: false,
                    archived: false,
                    created_at: now,
                    updated_at: now,
                },
            ],
        );
        self.populate_demo_subagents(tasks_thread, now);
        self.sessions_by_bot.insert(
            bot2_id,
            vec![Session {
                context: None,
                id: main2,
                bot_id: bot2_id,
                kind: SessionKind::Main,
                engine_session_id: Uuid::new_v4(),
                title: "Main".to_owned(),
                status: SessionStatus::Running,
                parent_id: None,
                worktree_path: None,
                unread_count: 2,
                parked: None,
                last_seq: 0,
                pinned: false,
                archived: false,
                created_at: now,
                updated_at: now,
            }],
        );
        self.sessions_by_bot.insert(
            bot3_id,
            vec![Session {
                context: None,
                id: main3,
                bot_id: bot3_id,
                kind: SessionKind::Main,
                engine_session_id: Uuid::new_v4(),
                title: "Main".to_owned(),
                status: SessionStatus::Idle,
                parent_id: None,
                worktree_path: None,
                unread_count: 0,
                parked: None,
                last_seq: 0,
                pinned: false,
                archived: false,
                created_at: now,
                updated_at: now,
            }],
        );

        self.selected_session_id = Some(main1);
        self.events_by_session.insert(
            thread1,
            vec![SessionEvent {
                seq: 1,
                session_id: thread1,
                ts: now,
                payload: EventPayload::AssistantText {
                    text: "Benchmarked SQLite FTS5 over 100k events: **1.8ms** median query time with WAL + FULLFSYNC.".to_owned(),
                    thinking_duration_ms: Some(190),
                },
            }],
        );
        self.events_by_session.insert(
            main1,
            vec![
                SessionEvent {
                    seq: 1,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::ContextCompacted {
                        trigger: "auto".to_owned(),
                        pre_tokens: Some(168_000),
                        post_tokens: Some(12_400),
                    },
                },
                SessionEvent {
                    seq: 2,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::UserMessage {
                        steered: false,
                        delivery_id: Uuid::new_v4(),
                        text: "Verify untouched Claude Code CLI, Harness-MCP tools, and SQLite WAL locking.".to_owned(),
                        attachments: Vec::new(),
                        origin: None,
                    },
                },
                SessionEvent {
                    seq: 3,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::AssistantThinking {
                        text: "Checking workspace test results first, then verifying the MCP loopback route registration and SQLite WAL lock guarantees.".to_owned(),
                        duration_ms: Some(1240),
                    },
                },
                SessionEvent {
                    seq: 4,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::ToolCall {
                        tool_use_id: "toolu_demo_1".to_owned(),
                        tool_name: "Bash".to_owned(),
                        input: json!({"command": "cargo test --workspace"}),
                    },
                },
                SessionEvent {
                    seq: 5,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::ToolResult {
                        tool_use_id: "toolu_demo_1".to_owned(),
                        content: demo_cargo_test_output(),
                        is_error: false,
                    },
                },
                SessionEvent {
                    seq: 6,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::ToolCall {
                        tool_use_id: "toolu_demo_edit".to_owned(),
                        tool_name: "Edit".to_owned(),
                        input: json!({
                            "file_path": "crates/hespa-daemon/src/server.rs",
                            "old_string": ".route(\"/ws\", get(ws_handler))",
                            "new_string": ".route(\"/ws\", get(ws_handler))\n        .route(\"/mcp\", post(mcp_http_handler))"
                        }),
                    },
                },
                SessionEvent {
                    seq: 7,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::ToolResult {
                        tool_use_id: "toolu_demo_edit".to_owned(),
                        content: "Updated crates/hespa-daemon/src/server.rs".to_owned(),
                        is_error: false,
                    },
                },
                SessionEvent {
                    seq: 8,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::AssistantText {
                        text: "## Verification complete\n\n> All workspace invariants hold under strict clippy and WAL concurrency.\n\n| Subsystem | Status | Notes |\n| --- | --- | --- |\n| Claude Code CLI | Ready | All built-in tools intact |\n| Harness-MCP | Ready | Loopback `/mcp` with Bearer tokens |\n| SQLite Store | Ready | Exclusive lock + WAL + FTS5 |\n\n```rust\n// Open single-owner durable store\nlet store = Store::open(&data_dir)?;\nlet count = 24;\n```".to_owned(),
                        thinking_duration_ms: Some(1240),
                    },
                },
                SessionEvent {
                    seq: 9,
                    session_id: main1,
                    ts: now,
                    payload: EventPayload::TurnComplete {
                        usage: TurnUsage {
                            context: Some(ContextUsage {
                                used_tokens: 29_480,
                                window_tokens: 200_000,
                            }),
                            input_tokens: 18,
                            output_tokens: 142,
                            cache_read_tokens: 28400,
                            cache_creation_tokens: 920,
                            thinking_tokens: 64,
                            cost_usd: 0.019,
                            duration_ms: 1840,
                        },
                        is_error: false,
                        result_text: None,
                    },
                },
            ],
        );

        self.pending_permissions.insert(
            main1,
            vec![PendingPermission {
                request_id: "demo_perm_1".to_owned(),
                session_id: main1,
                tool_use_id: Some("toolu_demo_2".to_owned()),
                tool_name: "Write".to_owned(),
                description: Some("Cargo.toml".to_owned()),
                input: json!({"file_path": "Cargo.toml"}),
                suggestions: vec![json!({
                    "type": "setMode",
                    "mode": "acceptEdits",
                    "destination": "session"
                })],
                created_at: now,
            }, PendingPermission {
                request_id: "demo_perm_2".to_owned(),
                session_id: main1,
                tool_use_id: Some("toolu_demo_3".to_owned()),
                tool_name: "Bash".to_owned(),
                description: Some("npm test -- --watch=false".to_owned()),
                input: json!({"command": "npm test -- --watch=false"}),
                suggestions: vec![json!({
                    "type": "addRules",
                    "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
                    "behavior": "allow",
                    "destination": "localSettings"
                })],
                created_at: now,
            }, PendingPermission {
                request_id: "demo_question_1".to_owned(),
                session_id: main1,
                tool_use_id: Some("toolu_demo_4".to_owned()),
                tool_name: "AskUserQuestion".to_owned(),
                description: None,
                input: json!({"questions": [
                    {
                        "question": "Which database should the cache layer use?",
                        "header": "Database",
                        "multiSelect": false,
                        "options": [
                            {"label": "SQLite", "description": "Embedded, zero setup, single file on disk"},
                            {"label": "Redis", "description": "Shared across processes, needs a running server"},
                            {"label": "In-memory", "description": "Fastest, lost on restart"}
                        ]
                    },
                    {
                        "question": "Which checks should run before every commit?",
                        "header": "Checks",
                        "multiSelect": true,
                        "options": [
                            {"label": "cargo fmt", "description": "Formatting"},
                            {"label": "cargo clippy", "description": "Lints with -D warnings"},
                            {"label": "cargo test", "description": "Unit and integration tests"}
                        ]
                    }
                ]}),
                suggestions: Vec::new(),
                created_at: now,
            }, PendingPermission {
                request_id: "demo_plan_1".to_owned(),
                session_id: main1,
                tool_use_id: Some("toolu_demo_5".to_owned()),
                tool_name: "ExitPlanMode".to_owned(),
                description: None,
                input: json!({"plan": "# Add a response cache\n\n1. Add a `cache` module with a TTL map keyed by request hash.\n2. Wrap `fetch_page` so hits skip the network.\n3. Expose `cache.ttl_secs` in `config.toml` (default 300).\n4. Cover hit, miss and expiry with unit tests.\n\n**Out of scope:** persistence across restarts."}),
                suggestions: Vec::new(),
                created_at: now,
            }],
        );

        self.postfach = vec![
            PostfachItem {
                id: Uuid::new_v4(),
                bot_id: bot1_id,
                session_id: Some(thread1),
                title: "SQLite FTS5 benchmark finished".to_owned(),
                summary: "Median FTS5 latency is 1.8ms across 100k events with WAL + FULLFSYNC."
                    .to_owned(),
                read: false,
                created_at: now - ChronoDuration::minutes(12),
                untrusted: false,
            },
            PostfachItem {
                id: Uuid::new_v4(),
                bot_id: bot2_id,
                session_id: Some(main2),
                title: "Tailscale peer health check".to_owned(),
                summary: "All 3 Tailnet hosts reachable (<14ms RTT).".to_owned(),
                read: true,
                created_at: now - ChronoDuration::hours(2),
                untrusted: false,
            },
            PostfachItem {
                id: Uuid::new_v4(),
                bot_id: bot1_id,
                session_id: None,
                title: "Undelivered Telegram message".to_owned(),
                summary: "Gave up delivering to `123456789` after 57 attempts since \
                          2026-12-08 09:14 UTC. Last error: Telegram API returned error: \
                          Forbidden: bot was blocked by the user\nMessage: Nightly build \
                          finished: 412 tests passed, 0 failed."
                    .to_owned(),
                read: true,
                created_at: now - ChronoDuration::hours(5),
                untrusted: false,
            },
        ];

        self.proposals = vec![UserCoreProposal {
            id: Uuid::new_v4(),
            bot_id: bot1_id,
            session_id: Some(main1),
            proposed_text: "Prefer `cargo clippy --all-targets -- -D warnings` before every PR."
                .to_owned(),
            reason: "Observed consistent strict lint workflow across all Rust crates.".to_owned(),
            status: ProposalStatus::Pending,
            created_at: now - ChronoDuration::minutes(5),
        }];

        let job1_id = Uuid::new_v4();
        let job_evo_id = Uuid::new_v4();
        let job_backup_id = Uuid::new_v4();
        let job_standup_id = Uuid::new_v4();
        let job_audit_id = Uuid::new_v4();
        self.jobs = vec![
            Job {
                id: job1_id,
                bot_id: bot1_id,
                name: "repo-heartbeat".to_owned(),
                kind: JobKind::Heartbeat,
                spec: "1800".to_owned(),
                prompt: "Check CI failures and stale PRs; call nothing_to_do if green.".to_owned(),
                target: JobTarget::Thread,
                active_hours: Some("08:00-22:00".to_owned()),
                idle_only: true,
                pre_check_cmd: Some("git status --porcelain".to_owned()),
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action: JobAction::BotPrompt,
                delivery: JobDelivery::InboxOnOutput,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::minutes(24)),
                last_run_at: Some(now - ChronoDuration::minutes(6)),
                created_at: now - ChronoDuration::days(3),
            },
            Job {
                id: job_evo_id,
                bot_id: bot1_id,
                name: "nightly-skill-evolution".to_owned(),
                kind: JobKind::Cron,
                spec: "0 3 * * *".to_owned(),
                prompt: String::new(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action: JobAction::EvolveLayerA,
                delivery: JobDelivery::InboxOnOutput,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::hours(8)),
                last_run_at: Some(now - ChronoDuration::hours(16)),
                created_at: now - ChronoDuration::days(5),
            },
            Job {
                id: job_backup_id,
                bot_id: bot1_id,
                name: "daily-auto-backup".to_owned(),
                kind: JobKind::Cron,
                spec: "0 2 * * *".to_owned(),
                prompt: String::new(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: JobAction::Backup {
                    dest_dir: None,
                    keep_last: Some(7),
                },
                delivery: JobDelivery::Silent,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::hours(7)),
                last_run_at: Some(now - ChronoDuration::hours(17)),
                created_at: now - ChronoDuration::days(10),
            },
            Job {
                id: job_standup_id,
                bot_id: bot1_id,
                name: "weekday-standup".to_owned(),
                kind: JobKind::Cron,
                spec: "0 9 * * 1-5".to_owned(),
                prompt: "Summarize merged commits and open blockers into Inbox.".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: JobAction::BotPrompt,
                delivery: JobDelivery::ChannelPush,
                use_local_tz: false,
                timezone: None,
                deliver_to: Vec::new(),
                enabled: false,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::hours(14)),
                last_run_at: None,
                created_at: now - ChronoDuration::days(1),
            },
            Job {
                id: job_audit_id,
                bot_id: bot2_id,
                name: "tailscale-audit".to_owned(),
                kind: JobKind::Every,
                spec: "3600".to_owned(),
                prompt: "Verify Tailscale peer connectivity and daemon uptime.".to_owned(),
                target: JobTarget::Thread,
                active_hours: Some("07:00-23:00".to_owned()),
                idle_only: true,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action: JobAction::BotPrompt,
                delivery: JobDelivery::InboxAlways,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::minutes(45)),
                last_run_at: Some(now - ChronoDuration::minutes(15)),
                created_at: now - ChronoDuration::days(2),
            },
            Job {
                id: Uuid::new_v4(),
                bot_id: bot2_id,
                name: "release-feed".to_owned(),
                kind: JobKind::FeedWatch,
                spec: "https://example.com/releases.atom every=30m mode=batch max=5".to_owned(),
                prompt: "Summarize new releases and flag breaking changes.".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action: JobAction::BotPrompt,
                delivery: JobDelivery::InboxOnOutput,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::minutes(12)),
                last_run_at: Some(now - ChronoDuration::minutes(18)),
                created_at: now - ChronoDuration::days(6),
            },
            Job {
                id: Uuid::new_v4(),
                bot_id: bot1_id,
                name: "team-calendar".to_owned(),
                kind: JobKind::CalendarWatch,
                spec: "https://example.com/team.ics lead=30m mode=reminder".to_owned(),
                prompt: String::new(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: JobAction::Reminder,
                delivery: JobDelivery::ChannelPush,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::minutes(9)),
                last_run_at: Some(now - ChronoDuration::minutes(6)),
                created_at: now - ChronoDuration::days(3),
            },
            Job {
                id: Uuid::new_v4(),
                bot_id: bot1_id,
                name: "remind: Review the release notes".to_owned(),
                kind: JobKind::At,
                spec: (now + ChronoDuration::hours(2)).to_rfc3339(),
                prompt: "Review the release notes".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: JobAction::Reminder,
                delivery: JobDelivery::InboxOnOutput,
                use_local_tz: true,
                timezone: None,
                deliver_to: vec![
                    DeliveryTarget::Inbox,
                    DeliveryTarget::Channel {
                        channel: ChannelKind::Telegram,
                        chat: None,
                    },
                ],
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::hours(2)),
                last_run_at: None,
                created_at: now - ChronoDuration::minutes(3),
            },
            Job {
                id: Uuid::new_v4(),
                bot_id: bot1_id,
                name: "morning-digest".to_owned(),
                kind: JobKind::Cron,
                spec: "0 8 * * 1-5".to_owned(),
                prompt: String::new(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: JobAction::Digest { summarize: false },
                delivery: JobDelivery::InboxOnOutput,
                use_local_tz: true,
                timezone: Some("Europe/Berlin".to_owned()),
                deliver_to: vec![DeliveryTarget::Channel {
                    channel: ChannelKind::Slack,
                    chat: Some("D0DEMO".to_owned()),
                }],
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::hours(11)),
                last_run_at: Some(now - ChronoDuration::hours(13)),
                created_at: now - ChronoDuration::days(4),
            },
            Job {
                id: Uuid::new_v4(),
                bot_id: bot1_id,
                name: "morning-epic-report".to_owned(),
                kind: JobKind::Cron,
                spec: "0 7 * * 1-5".to_owned(),
                prompt: String::new(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: JobAction::EpicReport {
                    board: Some(DEFAULT_KANBAN_BOARD.to_owned()),
                },
                delivery: JobDelivery::InboxAlways,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
                enabled: true,
                webhook_secret: None,
                next_run_at: Some(now + ChronoDuration::hours(10)),
                last_run_at: Some(now - ChronoDuration::hours(14)),
                created_at: now - ChronoDuration::days(3),
            },
        ];

        self.job_runs = vec![
            JobRun {
                id: Uuid::new_v4(),
                job_id: job1_id,
                bot_id: bot1_id,
                trigger: "schedule".to_owned(),
                outcome: JobRunOutcome::SkippedPreCheck,
                session_id: None,
                summary: "Pre-check `git status --porcelain` returned empty (0 tokens)".to_owned(),
                started_at: now - ChronoDuration::minutes(6),
                finished_at: Some(now - ChronoDuration::minutes(6)),
                duration_ms: Some(42),
            },
            JobRun {
                id: Uuid::new_v4(),
                job_id: job1_id,
                bot_id: bot1_id,
                trigger: "manual".to_owned(),
                outcome: JobRunOutcome::Succeeded,
                session_id: Some(main1),
                summary: "Found 1 stale PR (#42) and posted CI summary to Inbox".to_owned(),
                started_at: now - ChronoDuration::minutes(36),
                finished_at: Some(now - ChronoDuration::minutes(35)),
                duration_ms: Some(14_200),
            },
            JobRun {
                id: Uuid::new_v4(),
                job_id: job1_id,
                bot_id: bot1_id,
                trigger: "schedule".to_owned(),
                outcome: JobRunOutcome::NothingToDo,
                session_id: Some(main1),
                summary: "All CI checks green; suppressed noisy Inbox digest".to_owned(),
                started_at: now - ChronoDuration::minutes(66),
                finished_at: Some(now - ChronoDuration::minutes(66)),
                duration_ms: Some(3_800),
            },
            JobRun {
                id: Uuid::new_v4(),
                job_id: job_evo_id,
                bot_id: bot1_id,
                trigger: "schedule".to_owned(),
                outcome: JobRunOutcome::Succeeded,
                session_id: None,
                summary: "Mined 2 friction episodes, proposed 1 skill candidate".to_owned(),
                started_at: now - ChronoDuration::hours(16),
                finished_at: Some(now - ChronoDuration::hours(16)),
                duration_ms: Some(8_400),
            },
            JobRun {
                id: Uuid::new_v4(),
                job_id: job_evo_id,
                bot_id: bot1_id,
                trigger: "schedule".to_owned(),
                outcome: JobRunOutcome::NothingToDo,
                session_id: None,
                summary: "0 open friction episodes — skipped LLM reflection".to_owned(),
                started_at: now - ChronoDuration::hours(40),
                finished_at: Some(now - ChronoDuration::hours(40)),
                duration_ms: Some(18),
            },
            JobRun {
                id: Uuid::new_v4(),
                job_id: job_backup_id,
                bot_id: bot1_id,
                trigger: "schedule".to_owned(),
                outcome: JobRunOutcome::Succeeded,
                session_id: None,
                summary: "VACUUM INTO snapshot saved (hespa.db + memory.db, kept 7)".to_owned(),
                started_at: now - ChronoDuration::hours(17),
                finished_at: Some(now - ChronoDuration::hours(17)),
                duration_ms: Some(190),
            },
            JobRun {
                id: Uuid::new_v4(),
                job_id: job_audit_id,
                bot_id: bot2_id,
                trigger: "schedule".to_owned(),
                outcome: JobRunOutcome::Failed,
                session_id: None,
                summary: "Timed out probing peer hetzner-eu after 10s".to_owned(),
                started_at: now - ChronoDuration::minutes(15),
                finished_at: Some(now - ChronoDuration::minutes(15)),
                duration_ms: Some(10_040),
            },
        ];

        let remote_host1 = HostNode {
            id: Uuid::new_v4(),
            name: "studio-m4".to_owned(),
            ws_url: "ws://studio-m4.ts.net:7420/ws".to_owned(),
            tailscale_name: Some("studio-m4.ts.net".to_owned()),
            created_at: now - ChronoDuration::days(5),
            auth_token_env: Some("HESPA_STUDIO_TOKEN".to_owned()),
        };
        let remote_host2 = HostNode {
            id: Uuid::new_v4(),
            name: "hetzner-eu".to_owned(),
            ws_url: "ws://hetzner-eu.ts.net:7420/ws".to_owned(),
            tailscale_name: Some("hetzner-eu.ts.net".to_owned()),
            created_at: now - ChronoDuration::days(2),
            auth_token_env: None,
        };
        let remote_host1_id = remote_host1.id;
        let remote_builder_id = Uuid::new_v4();
        let remote_main_sid = Uuid::new_v4();
        self.hosts = vec![remote_host1.clone(), remote_host2.clone()];
        self.remote_hosts = vec![
            RemoteHostState {
                host: remote_host1,
                connected: true,
                bots: vec![Bot {
                    acp: None,
                    id: remote_builder_id,
                    name: "builder".to_owned(),
                    engine: EngineKind::Codex,
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    workspace_path: "~/hespa/bots/builder".to_owned(),
                    persona: "Remote build & benchmark runner".to_owned(),
                    permissions: PermissionMode::BypassPermissions,
                    created_at: now,
                    isolated_profile: None,
                }],
                error: None,
            },
            RemoteHostState {
                host: remote_host2,
                connected: false,
                bots: Vec::new(),
                error: Some("unreachable: connection refused".to_owned()),
            },
        ];
        self.remote_sessions.insert(
            ("studio-m4".to_owned(), remote_builder_id),
            vec![Session {
                context: None,
                id: remote_main_sid,
                bot_id: remote_builder_id,
                kind: SessionKind::Main,
                engine_session_id: Uuid::new_v4(),
                title: "Main".to_owned(),
                status: SessionStatus::Idle,
                parent_id: None,
                worktree_path: None,
                unread_count: 0,
                parked: None,
                last_seq: 2,
                pinned: false,
                archived: false,
                created_at: now - ChronoDuration::minutes(20),
                updated_at: now - ChronoDuration::minutes(3),
            }],
        );
        self.events_by_session.insert(
            remote_main_sid,
            vec![
                SessionEvent {
                    seq: 1,
                    session_id: remote_main_sid,
                    ts: now - ChronoDuration::minutes(4),
                    payload: EventPayload::UserMessage {
                        steered: false,
                        delivery_id: Uuid::new_v4(),
                        text: "Check release build throughput on M4.".to_owned(),
                        attachments: Vec::new(),
                        origin: None,
                    },
                },
                SessionEvent {
                    seq: 2,
                    session_id: remote_main_sid,
                    ts: now - ChronoDuration::minutes(3),
                    payload: EventPayload::AssistantText {
                        text: "Clean workspace release build completed in **14.2s** with zero warnings.".to_owned(),
                        thinking_duration_ms: Some(410),
                    },
                },
            ],
        );

        self.knowledge_docs = vec![
            KnowledgeDoc {
                name: "architecture.md".to_owned(),
                content: "# Hespa Architecture\n\n- Single-owner SQLite WAL store\n- Untouched native CLI adapters (Claude Code, Codex, Gemini, Antigravity)\n- Loopback Harness-MCP bridge with Bearer tokens".to_owned(),
                updated_at: now - ChronoDuration::hours(3),
                source: KnowledgeSource::Shared,
                truncated: false,
            },
            KnowledgeDoc {
                name: "release-checklist.md".to_owned(),
                content: "# Release Checklist\n\n1. Run cargo clippy --all-targets -- -D warnings\n2. Run cargo test --workspace\n3. Verify Tailscale federation handshake".to_owned(),
                updated_at: now - ChronoDuration::days(1),
                source: KnowledgeSource::Shared,
                truncated: false,
            },
            KnowledgeDoc {
                name: "vault:Projects/Home Lab.md".to_owned(),
                content: "# Home Lab\n\n- NAS backups run nightly at 02:00\n- Router firmware: check monthly\n\n_Read-only note from the external vault._".to_owned(),
                updated_at: now - ChronoDuration::days(4),
                source: KnowledgeSource::Vault,
                truncated: false,
            },
        ];

        self.quota_stats = Some(QuotaStats {
            utilization_pct: Some(24.0),
            throttle_pct: 80.0,
            total_cost_usd: 0.1425,
            cache_hit_ratio: 0.892,
            bot_costs: vec![
                BotCostSummary {
                    bot_id: bot1_id,
                    bot_name: "architect".to_owned(),
                    turns: 14,
                    cost_usd: 0.0980,
                    input_tokens: 2450,
                    output_tokens: 6180,
                    cache_read_tokens: 248_000,
                },
                BotCostSummary {
                    bot_id: bot2_id,
                    bot_name: "ops".to_owned(),
                    turns: 9,
                    cost_usd: 0.0445,
                    input_tokens: 1320,
                    output_tokens: 2890,
                    cache_read_tokens: 112_400,
                },
            ],
            engines: demo_engine_quotas(now.timestamp()),
        });

        let fact_v4_id = Uuid::new_v4();
        self.memory_facts = vec![
            MemoryFact {
                id: fact_v4_id,
                bot_id: None,
                subject: "hespa".to_owned(),
                predicate: "protocol_version".to_owned(),
                object: "v4 (memory, rooms, audit, remote stream)".to_owned(),
                valid_from: now - ChronoDuration::hours(6),
                valid_until: None,
                observed_at: now - ChronoDuration::hours(6),
                source_session_id: Some(main1),
                source_seq: Some(7),
                epistemic: EpistemicState::Confirmed,
                base_salience: 0.9,
                access_count: 8,
                superseded_by: None,
                invalidation_reason: None,
            },
            MemoryFact {
                id: Uuid::new_v4(),
                bot_id: None,
                subject: "workspace".to_owned(),
                predicate: "lint_policy".to_owned(),
                object: "clippy -D warnings, zero unsafe, zero unwrap".to_owned(),
                valid_from: now - ChronoDuration::days(4),
                valid_until: None,
                observed_at: now - ChronoDuration::days(4),
                source_session_id: Some(main1),
                source_seq: Some(1),
                epistemic: EpistemicState::Confirmed,
                base_salience: 0.85,
                access_count: 14,
                superseded_by: None,
                invalidation_reason: None,
            },
            MemoryFact {
                id: Uuid::new_v4(),
                bot_id: Some(bot1_id),
                subject: "sqlite_store".to_owned(),
                predicate: "median_fts5_latency".to_owned(),
                object: "1.8ms over 100k events with WAL".to_owned(),
                valid_from: now - ChronoDuration::hours(2),
                valid_until: None,
                observed_at: now - ChronoDuration::hours(2),
                source_session_id: Some(thread1),
                source_seq: Some(1),
                epistemic: EpistemicState::Inferred,
                base_salience: 0.55,
                access_count: 3,
                superseded_by: None,
                invalidation_reason: None,
            },
            MemoryFact {
                id: Uuid::new_v4(),
                bot_id: None,
                subject: "hespa".to_owned(),
                predicate: "protocol_version".to_owned(),
                object: "v3 (legacy mesh)".to_owned(),
                valid_from: now - ChronoDuration::days(14),
                valid_until: Some(now - ChronoDuration::hours(6)),
                observed_at: now - ChronoDuration::days(14),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: 0.4,
                access_count: 5,
                superseded_by: Some(fact_v4_id),
                invalidation_reason: Some("Superseded by protocol v4 upgrade".to_owned()),
            },
        ];
        self.memory_stats = MemoryStats {
            active_facts: 3,
            invalidated_facts: 1,
            confirmed_facts: 2,
            inferred_facts: 1,
            total_recalls: 12,
            access_log_rows: 12,
            embeddings: None,
        };

        let room_arch_id = Uuid::new_v4();
        let room_rel_id = Uuid::new_v4();
        self.rooms = vec![
            Room {
                id: room_arch_id,
                name: "architecture".to_owned(),
                bot_ids: vec![bot1_id, bot2_id],
                created_at: now - ChronoDuration::hours(8),
                updated_at: now - ChronoDuration::minutes(10),
            },
            Room {
                id: room_rel_id,
                name: "release-v0.3".to_owned(),
                bot_ids: vec![bot1_id, bot2_id, bot3_id],
                created_at: now - ChronoDuration::hours(2),
                updated_at: now - ChronoDuration::minutes(25),
            },
        ];
        self.room_messages.insert(
            room_arch_id,
            vec![
                RoomMessage {
                    id: 1,
                    room_id: room_arch_id,
                    sender: "user".to_owned(),
                    sender_bot_id: None,
                    text: "@architect @ops verify protocol v4 frame compatibility before cut."
                        .to_owned(),
                    ts: now - ChronoDuration::minutes(18),
                },
                RoomMessage {
                    id: 2,
                    room_id: room_arch_id,
                    sender: "architect".to_owned(),
                    sender_bot_id: Some(bot1_id),
                    text: "All v4 frames round-trip cleanly; MIN_PROTOCOL_VERSION stays 1."
                        .to_owned(),
                    ts: now - ChronoDuration::minutes(14),
                },
                RoomMessage {
                    id: 3,
                    room_id: room_arch_id,
                    sender: "ops".to_owned(),
                    sender_bot_id: Some(bot2_id),
                    text: "Tailscale relay stream tested against studio-m4 at 11ms RTT.".to_owned(),
                    ts: now - ChronoDuration::minutes(10),
                },
            ],
        );
        self.room_messages.insert(
            room_rel_id,
            vec![RoomMessage {
                id: 4,
                room_id: room_rel_id,
                sender: "user".to_owned(),
                sender_bot_id: None,
                text: "Checklist open for v0.3 sign-off.".to_owned(),
                ts: now - ChronoDuration::minutes(25),
            }],
        );

        self.audit_entries = vec![
            AuditEntry {
                id: 105,
                ts: now - ChronoDuration::minutes(2),
                bot_id: Some(bot1_id),
                session_id: Some(main1),
                kind: "permission".to_owned(),
                summary: "Pending Write permission on Cargo.toml".to_owned(),
            },
            AuditEntry {
                id: 104,
                ts: now - ChronoDuration::minutes(4),
                bot_id: Some(bot1_id),
                session_id: Some(main1),
                kind: "tool_call".to_owned(),
                summary: "Edit crates/hespa-daemon/src/server.rs".to_owned(),
            },
            AuditEntry {
                id: 103,
                ts: now - ChronoDuration::minutes(7),
                bot_id: Some(bot1_id),
                session_id: Some(main1),
                kind: "memory_write".to_owned(),
                summary: "Recorded hespa · protocol_version → v4".to_owned(),
            },
            AuditEntry {
                id: 102,
                ts: now - ChronoDuration::minutes(15),
                bot_id: Some(bot2_id),
                session_id: None,
                kind: "pre_check_skip".to_owned(),
                summary: "Job repo-heartbeat skipped (clean tree)".to_owned(),
            },
            AuditEntry {
                id: 101,
                ts: now - ChronoDuration::minutes(32),
                bot_id: Some(bot1_id),
                session_id: Some(thread1),
                kind: "worktree_merge".to_owned(),
                summary: "Merged sqlite-fts5-bench into main".to_owned(),
            },
        ];

        self.checkpoints_by_session.insert(
            main1,
            vec![
                Checkpoint {
                    id: Uuid::new_v4(),
                    session_id: main1,
                    seq: 6,
                    git_head: "a3f9c12e84b109d4".to_owned(),
                    stash_ref: Some("stash@{0}".to_owned()),
                    label: "After Edit server.rs".to_owned(),
                    created_at: now - ChronoDuration::minutes(4),
                },
                Checkpoint {
                    id: Uuid::new_v4(),
                    session_id: main1,
                    seq: 2,
                    git_head: "8b21d40f7a901c22".to_owned(),
                    stash_ref: None,
                    label: "Before verification turn".to_owned(),
                    created_at: now - ChronoDuration::minutes(12),
                },
            ],
        );

        let lib_rust_id = Uuid::new_v4();
        let lib_fs_id = Uuid::new_v4();
        let lib_ops_id = Uuid::new_v4();
        self.library_items = vec![
            LibraryItem {
                id: lib_rust_id,
                kind: LibraryItemKind::Skill,
                name: "rust-strict".to_owned(),
                description: "Zero-unwrap strict Rust & clippy workflow".to_owned(),
                content: "Always run cargo clippy --all-targets -- -D warnings.".to_owned(),
                created_at: now - ChronoDuration::days(6),
            },
            LibraryItem {
                id: lib_fs_id,
                kind: LibraryItemKind::Mcp,
                name: "filesystem".to_owned(),
                description: "Scoped workspace file inspector MCP".to_owned(),
                content: r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-filesystem","."]}"#.to_owned(),
                created_at: now - ChronoDuration::days(4),
            },
            LibraryItem {
                id: lib_ops_id,
                kind: LibraryItemKind::Skill,
                name: "incident-triage".to_owned(),
                description: "Structured Tailscale & daemon diagnostics".to_owned(),
                content: "Collect RTT, journal logs, and WAL lock state first.".to_owned(),
                created_at: now - ChronoDuration::days(2),
            },
        ];
        self.bot_library
            .insert(bot1_id, vec![lib_rust_id, lib_fs_id]);
        self.bot_library.insert(bot2_id, vec![lib_ops_id]);

        // Multi-Agent Kanban demo tasks & comments
        let kb1 = Uuid::new_v4();
        let kb2 = Uuid::new_v4();
        let kb3 = Uuid::new_v4();
        let kb4 = Uuid::new_v4();
        let kb5 = Uuid::new_v4();
        let kb6 = Uuid::new_v4();
        let kb7 = Uuid::new_v4();
        let kb8 = Uuid::new_v4();
        self.kanban_board = DEFAULT_KANBAN_BOARD.to_owned();
        // A goal with a turn gate and a final-stage repository gate (`.hespa.toml`).
        self.goals_by_session.insert(
            tasks_thread,
            SessionGoal {
                id: Uuid::new_v4(),
                session_id: tasks_thread,
                objective: "Audit WebSocket auth middleware".to_owned(),
                contract: GoalContract::default(),
                subgoals: Vec::new(),
                quality_gates: vec!["cargo check -p hespa-daemon".to_owned()],
                staged_gates: vec![QualityGate {
                    cmd: "cargo test --workspace".to_owned(),
                    timeout_secs: Some(900),
                    stage: GateStage::Final,
                }],
                max_turns: 20,
                turns_used: 4,
                status: GoalStatus::Active,
                last_gate_summary: Some("1/1 gates passed".to_owned()),
                created_at: now - ChronoDuration::hours(1),
                updated_at: now - ChronoDuration::minutes(9),
            },
        );
        self.kanban_tasks = vec![
            KanbanTask {
                id: kb1,
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                title: "Verify Protocol v5 frame roundtrips".to_owned(),
                body: "Run full workspace tests and confirm serde compatibility.".to_owned(),
                status: KanbanStatus::Running,
                assignee_bot_id: Some(bot1_id),
                reviewer_bot_id: Some(bot2_id),
                workspace_mode: KanbanWorkspaceMode::Worktree,
                worktree_path: Some("~/hespa/worktrees/proto-v5".to_owned()),
                session_id: Some(main1),
                pr_url: None,
                goal_mode: true,
                quality_gate_cmd: Some("cargo test -p hespa-proto".to_owned()),
                parent_ids: Vec::new(),
                artifacts: vec!["proto-report.md".to_owned()],
                retries: 0,
                max_retries: 2,
                last_error: None,
                ship: Default::default(),
                created_at: now - ChronoDuration::hours(2),
                updated_at: now - ChronoDuration::minutes(5),
            },
            KanbanTask {
                id: kb2,
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                title: "Benchmark Tailscale mesh relay".to_owned(),
                body: "Measure p95 latency across studio-m4 and hetzner-eu.".to_owned(),
                status: KanbanStatus::Ready,
                assignee_bot_id: Some(bot2_id),
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                worktree_path: None,
                session_id: None,
                pr_url: None,
                goal_mode: false,
                quality_gate_cmd: None,
                parent_ids: Vec::new(),
                artifacts: Vec::new(),
                retries: 0,
                max_retries: 2,
                last_error: None,
                ship: Default::default(),
                created_at: now - ChronoDuration::hours(1),
                updated_at: now - ChronoDuration::minutes(12),
            },
            KanbanTask {
                id: kb4,
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                title: "Audit WebSocket auth middleware".to_owned(),
                body: "Overnight run; waits out the usage limit and continues.".to_owned(),
                status: KanbanStatus::Running,
                assignee_bot_id: Some(bot1_id),
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                worktree_path: None,
                session_id: Some(tasks_thread),
                pr_url: None,
                goal_mode: true,
                quality_gate_cmd: None,
                parent_ids: Vec::new(),
                artifacts: Vec::new(),
                retries: 0,
                max_retries: 2,
                last_error: None,
                ship: Default::default(),
                created_at: now - ChronoDuration::hours(1),
                updated_at: now - ChronoDuration::minutes(9),
            },
            KanbanTask {
                id: kb3,
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                title: "Publish v0.4 release notes".to_owned(),
                body: "Draft concise changelog once verification gates pass.".to_owned(),
                status: KanbanStatus::Todo,
                assignee_bot_id: None,
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                worktree_path: None,
                session_id: None,
                pr_url: None,
                goal_mode: false,
                quality_gate_cmd: None,
                parent_ids: vec![kb1],
                artifacts: Vec::new(),
                retries: 0,
                max_retries: 2,
                last_error: None,
                ship: Default::default(),
                created_at: now - ChronoDuration::minutes(30),
                updated_at: now - ChronoDuration::minutes(30),
            },
            KanbanTask {
                id: kb5,
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                title: "Add retry backoff to webhook sender".to_owned(),
                body: "Exponential backoff with jitter for outbound webhooks; cap at 60s."
                    .to_owned(),
                status: KanbanStatus::AwaitingCi,
                assignee_bot_id: Some(bot1_id),
                reviewer_bot_id: Some(bot2_id),
                workspace_mode: KanbanWorkspaceMode::Worktree,
                worktree_path: Some("~/hespa/worktrees/webhook-backoff".to_owned()),
                session_id: None,
                pr_url: Some("https://github.com/example/app/pull/128".to_owned()),
                goal_mode: false,
                quality_gate_cmd: Some("cargo test".to_owned()),
                parent_ids: Vec::new(),
                artifacts: Vec::new(),
                retries: 0,
                max_retries: 2,
                last_error: None,
                ship: KanbanShipState {
                    pr_number: Some(128),
                    base_branch: Some("main".to_owned()),
                    head_sha: Some("3f9c2a17b04e".to_owned()),
                    ci: KanbanCiState::Failing,
                    failing_checks: vec!["clippy".to_owned(), "test (ubuntu-latest)".to_owned()],
                    pending_checks: vec!["test (macos-latest)".to_owned()],
                    fix_dispatched_sha: Some("3f9c2a17b04e".to_owned()),
                    ci_fix_rounds: 1,
                    review_rounds: 1,
                    merge: KanbanMergeState::None,
                    checked_at: Some(now - ChronoDuration::minutes(3)),
                    note: Some("CI-fix turn dispatched for 2 failing checks".to_owned()),
                    branch: Some("hespa/webhook-backoff-3f9c".to_owned()),
                    pr_feedback: vec![KanbanPrFeedback {
                        id: 3012,
                        kind: KanbanPrFeedbackKind::ReviewComment,
                        author: "maintainer".to_owned(),
                        body: "Cap the jitter so retries never exceed the 60s ceiling.".to_owned(),
                        path: Some("src/webhooks/backoff.rs".to_owned()),
                        line: Some(41),
                        url: None,
                        received_at: now - ChronoDuration::seconds(40),
                    }],
                    pr_feedback_sent: vec![KanbanPrFeedback {
                        id: 3007,
                        kind: KanbanPrFeedbackKind::Review,
                        author: "maintainer".to_owned(),
                        body: "Please log each retry at debug level.".to_owned(),
                        path: None,
                        line: None,
                        url: None,
                        received_at: now - ChronoDuration::minutes(25),
                    }],
                    pr_feedback_sha: Some("3f9c2a17b04e".to_owned()),
                    pr_feedback_rounds: 2,
                    pr_feedback_replied: 3,
                    ..KanbanShipState::default()
                },
                created_at: now - ChronoDuration::hours(5),
                updated_at: now - ChronoDuration::minutes(3),
            },
            KanbanTask {
                id: kb6,
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                title: "Paginate audit log API".to_owned(),
                body: "Cursor-based pagination for /audit with stable ordering.".to_owned(),
                status: KanbanStatus::Review,
                assignee_bot_id: Some(bot1_id),
                reviewer_bot_id: Some(bot2_id),
                workspace_mode: KanbanWorkspaceMode::Worktree,
                worktree_path: Some("~/hespa/worktrees/audit-pagination".to_owned()),
                session_id: None,
                pr_url: None,
                goal_mode: false,
                quality_gate_cmd: None,
                parent_ids: vec![kb5],
                artifacts: Vec::new(),
                retries: 0,
                max_retries: 2,
                last_error: None,
                ship: KanbanShipState {
                    review_rounds: 2,
                    note: Some("Reviewer asked for an index on (ts, id)".to_owned()),
                    branch: Some("hespa/audit-pagination-8d21".to_owned()),
                    stack_parent: Some(kb5),
                    stack_fork_sha: Some("3f9c2a17b04e".to_owned()),
                    conflict_rounds: 1,
                    integrity_flags: vec![
                        "Added `#[ignore` in `tests/audit_api.rs`".to_owned(),
                        "Changed gate/CI configuration `.github/workflows/ci.yml`".to_owned(),
                    ],
                    integrity_accepted: vec![
                        "Changed gate/CI configuration `.github/workflows/ci.yml`".to_owned(),
                    ],
                    ci_batch: Some(KanbanCiBatch {
                        head_sha: "8d21b0c4e9fa".to_owned(),
                        runs: vec![
                            KanbanCiRun {
                                name: "ci".to_owned(),
                                conclusion: "failure".to_owned(),
                                run_id: Some(9182),
                                url: None,
                            },
                            KanbanCiRun {
                                name: "lint".to_owned(),
                                conclusion: "failure".to_owned(),
                                run_id: Some(9183),
                                url: None,
                            },
                        ],
                        owner_repo: None,
                        first_at: now - ChronoDuration::seconds(50),
                        last_at: now - ChronoDuration::seconds(20),
                    }),
                    ..KanbanShipState::default()
                },
                created_at: now - ChronoDuration::hours(4),
                updated_at: now - ChronoDuration::minutes(20),
            },
            KanbanTask {
                id: kb7,
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                title: "Design rate-limit config schema".to_owned(),
                body: "Per-token and per-route limits in config.toml with sane defaults."
                    .to_owned(),
                status: KanbanStatus::Planned,
                assignee_bot_id: Some(bot1_id),
                reviewer_bot_id: Some(bot2_id),
                workspace_mode: KanbanWorkspaceMode::Worktree,
                worktree_path: None,
                session_id: None,
                pr_url: None,
                goal_mode: false,
                quality_gate_cmd: None,
                parent_ids: Vec::new(),
                artifacts: Vec::new(),
                retries: 0,
                max_retries: 2,
                last_error: None,
                ship: KanbanShipState::default(),
                created_at: now - ChronoDuration::minutes(4),
                updated_at: now - ChronoDuration::minutes(4),
            },
            KanbanTask {
                id: kb8,
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                title: "Enforce rate limits in the WebSocket gateway".to_owned(),
                body: "Token-bucket limiter keyed by token; 429 frame with retry-after.".to_owned(),
                status: KanbanStatus::Planned,
                assignee_bot_id: Some(bot1_id),
                reviewer_bot_id: Some(bot2_id),
                workspace_mode: KanbanWorkspaceMode::Worktree,
                worktree_path: None,
                session_id: None,
                pr_url: None,
                goal_mode: false,
                quality_gate_cmd: Some("cargo test".to_owned()),
                parent_ids: vec![kb7],
                artifacts: Vec::new(),
                retries: 0,
                max_retries: 2,
                last_error: None,
                ship: KanbanShipState::default(),
                created_at: now - ChronoDuration::minutes(4),
                updated_at: now - ChronoDuration::minutes(4),
            },
        ];
        self.kanban_plans = vec![KanbanPlan {
            board: DEFAULT_KANBAN_BOARD.to_owned(),
            status: KanbanPlanStatus::Pending,
            session_id: Some(main1),
            task_count: 2,
            feedback: None,
            created_at: now - ChronoDuration::minutes(6),
            updated_at: now - ChronoDuration::minutes(4),
        }];
        self.kanban_open_count = self
            .kanban_tasks
            .iter()
            .filter(|t| t.status.is_open())
            .count();
        self.kanban_board_settings.insert(
            DEFAULT_KANBAN_BOARD.to_owned(),
            KanbanBoardSettings {
                board: DEFAULT_KANBAN_BOARD.to_owned(),
                ship: Some(KanbanShipMode::Pr),
                auto_merge: Some(true),
                draft: None,
                labels: Some(vec!["autopilot".to_owned()]),
                max_review_rounds: Some(3),
                max_ci_fix_rounds: None,
                auto_approve_plan: None,
                max_conflict_rounds: Some(2),
                gate_integrity: None,
            },
        );
        self.kanban_epic_report = Some(super::kanban_ship::local_epic_report(
            &self.kanban_tasks,
            Some(DEFAULT_KANBAN_BOARD),
            now,
        ));
        self.kanban_comments.insert(
            kb1,
            vec![KanbanComment {
                id: 1,
                task_id: kb1,
                author: "architect".to_owned(),
                body: "All 7 protocol v5 serde roundtrip tests passed.".to_owned(),
                created_at: now - ChronoDuration::minutes(6),
            }],
        );

        // Event-Hooks & Outbound Webhooks demo entries
        self.hooks = vec![
            HookConfig {
                id: "guard-rm".to_owned(),
                name: "Block destructive Bash".to_owned(),
                enabled: true,
                events: vec![HookEvent::ToolPre],
                action: HookAction::Shell {
                    fail_open: false,
                    command: "hespa-guard-tool".to_owned(),
                    timeout_secs: 10,
                },
            },
            HookConfig {
                id: "lint-hint".to_owned(),
                name: "Annotate edits with lint hints".to_owned(),
                enabled: true,
                events: vec![HookEvent::ToolPre],
                action: HookAction::Shell {
                    fail_open: true,
                    command: "./scripts/lint-hint.sh".to_owned(),
                    timeout_secs: 5,
                },
            },
            HookConfig {
                id: "notify-done".to_owned(),
                name: "Goal & Kanban webhook".to_owned(),
                enabled: true,
                events: vec![HookEvent::GoalAchieved, HookEvent::KanbanDone],
                action: HookAction::Webhook {
                    url: "https://hooks.internal.ts.net/hespa".to_owned(),
                    secret_env: Some("HESPA_HOOK_SECRET".to_owned()),
                    timeout_secs: 15,
                },
            },
        ];
        self.hooks_count = self.hooks.len();
        self.config_issues = super::config_issues::demo_config_issues();
        self.maintenance = Some(super::maintenance::demo_maintenance_status(
            chrono::Utc::now(),
        ));

        // Multi-Media AI Playbooks demo entries (domain-agnostic Rust systems sample)
        self.playbook_capabilities = Some(hespa_proto::PlaybookCapabilities {
            playbooks_dir: "~/.local/share/hespa/playbooks".to_owned(),
            yt_dlp: true,
            ffmpeg: true,
            whisper_cli: true,
            pdftotext: true,
            pdftoppm: true,
            unzip: true,
            llm_configured: false,
            llm_model: None,
            llm_vision: false,
        });
        self.active_playbook = Some("rust".to_owned());
        self.playbooks = vec![hespa_proto::PlaybookSummary {
            slug: "rust".to_owned(),
            observation_count: 3,
            guide_count: 1,
            queue_pending: 1,
            top_tags: vec![
                ("async-locks".to_owned(), 2),
                ("backpressure".to_owned(), 2),
                ("sqlite-wal".to_owned(), 1),
            ],
            updated_at: now,
        }];
        self.playbook_handbook_md = "# Playbook: rust\n\n\
## Core Principles\n\
1. **Never hold a `std::sync::MutexGuard` across `.await`** — scope locks tightly or use message passing.\n\
2. **Always bound channels** (`tokio::sync::mpsc::channel(256)`) for explicit backpressure.\n\
3. **Prefer single-owner SQLite WAL** for local daemons.\n"
            .to_owned();
        self.playbook_guides = vec![hespa_proto::PlaybookGuideSummary {
            slug: "async-locks".to_owned(),
            rel_path: "guides/async-locks.md".to_owned(),
            title: "Guide: async-locks (rust)".to_owned(),
            updated_at: now,
        }];
        self.playbook_observations = vec![
            hespa_proto::PlaybookObservationSummary {
                slug: "tokio-concurrency".to_owned(),
                rel_path: "observations/tokio-concurrency.md".to_owned(),
                title: "Tokio Concurrency & Backpressure Patterns".to_owned(),
                creator: "Systems Conf".to_owned(),
                source_url: "https://example.com/tokio".to_owned(),
                source_type: "web".to_owned(),
                source_kind: hespa_proto::PlaybookSourceKind::WebArticle,
                transcript_source: "html".to_owned(),
                skill_level: "advanced".to_owned(),
                duration: "14k chars".to_owned(),
                ingested_at: "2026-12-07 12:00".to_owned(),
                versions: vec!["Tokio 1.40".to_owned()],
                stack: vec!["Rust 1.89".to_owned(), "Tokio".to_owned()],
                tags: vec!["async-locks".to_owned(), "backpressure".to_owned()],
                chapters_observed: 2,
            },
            hespa_proto::PlaybookObservationSummary {
                slug: "sqlite-wal-paper".to_owned(),
                rel_path: "observations/sqlite-wal-paper.md".to_owned(),
                title: "SQLite WAL & FTS5 Tuning Field Guide".to_owned(),
                creator: "Local PDF".to_owned(),
                source_url: "sqlite-wal.pdf".to_owned(),
                source_type: "pdf".to_owned(),
                source_kind: hespa_proto::PlaybookSourceKind::Document,
                transcript_source: "pdftotext".to_owned(),
                skill_level: "intermediate".to_owned(),
                duration: "24 pages".to_owned(),
                ingested_at: "2026-12-07 11:30".to_owned(),
                versions: vec!["SQLite 3.49".to_owned()],
                stack: vec!["SQLite".to_owned(), "FTS5".to_owned()],
                tags: vec!["sqlite-wal".to_owned()],
                chapters_observed: 3,
            },
            hespa_proto::PlaybookObservationSummary {
                slug: "session-deadlock-fix".to_owned(),
                rel_path: "observations/session-deadlock-fix.md".to_owned(),
                title: "Post-Mortem: Releasing RwLock Before Broadcast".to_owned(),
                creator: "bot:architect".to_owned(),
                source_url: "hespa://contribution".to_owned(),
                source_type: "contribution".to_owned(),
                source_kind: hespa_proto::PlaybookSourceKind::Session,
                transcript_source: "hespa-session".to_owned(),
                skill_level: "intermediate".to_owned(),
                duration: String::new(),
                ingested_at: "2026-12-07 10:15".to_owned(),
                versions: Vec::new(),
                stack: vec!["Rust".to_owned(), "Axum".to_owned()],
                tags: vec!["async-locks".to_owned(), "backpressure".to_owned()],
                chapters_observed: 1,
            },
        ];
        self.playbook_queue_lines = vec![
            "# Queue for Playbook \"rust\"".to_owned(),
            "https://example.com/zero-copy-io".to_owned(),
        ];

        // Hespa v0.4 Competitive Upgrades demo data
        self.bot_sandboxes.insert(
            bot1_id,
            BotSandboxConfig {
                bot_id: bot1_id,
                mode: SandboxMode::Docker,
                image: Some("ubuntu:24.04".to_owned()),
                network_none: true,
            },
        );
        self.bot_sandboxes.insert(
            bot2_id,
            BotSandboxConfig {
                bot_id: bot2_id,
                mode: SandboxMode::Podman,
                image: None,
                network_none: false,
            },
        );
        self.host_auth_envs
            .insert(remote_host1_id, "HESPA_STUDIO_TOKEN".to_owned());
        self.pairing_codes = vec![ChannelPairingCode {
            code: "HESPA7K2".to_owned(),
            channel: ChannelKind::Telegram,
            external_id: "tg:884210".to_owned(),
            display_name: "Alex Chen".to_owned(),
            created_at: now - ChronoDuration::minutes(4),
            expires_at: now + ChronoDuration::minutes(56),
        }];
        self.library_meta.insert(
            lib_rust_id,
            LibraryItemMeta {
                item_id: lib_rust_id,
                source_url: Some("https://agentskills.io/skills/rust-strict/SKILL.md".to_owned()),
                pinned_sha: Some("a3f9c12e".to_owned()),
                requires_bins: vec!["cargo".to_owned(), "rustc".to_owned()],
                requires_env: Vec::new(),
                requires_os: Vec::new(),
                pinned: true,
                archived: false,
                use_count: 14,
                last_used_at: Some(now - ChronoDuration::minutes(12)),
                eligible: true,
                missing_requirements: Vec::new(),
            },
        );
        self.library_meta.insert(
            lib_fs_id,
            LibraryItemMeta {
                item_id: lib_fs_id,
                source_url: None,
                pinned_sha: None,
                requires_bins: vec!["npx".to_owned()],
                requires_env: Vec::new(),
                requires_os: Vec::new(),
                pinned: false,
                archived: false,
                use_count: 6,
                last_used_at: Some(now - ChronoDuration::hours(2)),
                eligible: true,
                missing_requirements: Vec::new(),
            },
        );
        self.library_meta.insert(
            lib_ops_id,
            LibraryItemMeta {
                item_id: lib_ops_id,
                source_url: Some(
                    "https://agentskills.io/skills/incident-triage/SKILL.md".to_owned(),
                ),
                pinned_sha: None,
                requires_bins: vec!["tailscale".to_owned(), "journalctl".to_owned()],
                requires_env: Vec::new(),
                requires_os: vec!["linux".to_owned()],
                pinned: false,
                archived: false,
                use_count: 2,
                last_used_at: None,
                eligible: false,
                missing_requirements: vec!["bin:journalctl".to_owned()],
            },
        );
        self.job_scratches.insert(
            job1_id,
            "Last check: all workspace crates green.\nPR #42 awaiting reviewer sign-off."
                .to_owned(),
        );
        self.kanban_contracts
            .insert(kb1, "acme/hespa-harness".to_owned());

        // Hespa Evolution (Layer A: ACE/GEPA skills & friction + Layer B: DGM/HGM code archive)
        let evo_ep1 = Uuid::new_v4();
        let evo_ep2 = Uuid::new_v4();
        self.evolution_episodes = vec![
            FrictionEpisode {
                id: evo_ep1,
                bot_id: bot1_id,
                session_id: main1,
                kind: FrictionKind::GateFailureRecovery,
                fingerprint: "clippy-await-holding-lock".to_owned(),
                tool_name: Some("Bash".to_owned()),
                error_summary: "clippy::await_holding_lock failed on MutexGuard across .await"
                    .to_owned(),
                recovery_summary:
                    "Scoped MutexGuard drop before .await; cargo clippy -D warnings passed"
                        .to_owned(),
                occurrences: 3,
                mined_at: now - ChronoDuration::minutes(25),
                consumed: true,
            },
            FrictionEpisode {
                id: evo_ep2,
                bot_id: bot2_id,
                session_id: main2,
                kind: FrictionKind::ToolErrorRecovery,
                fingerprint: "cargo-test-sqlite-wal-busy".to_owned(),
                tool_name: Some("Bash".to_owned()),
                error_summary: "SQLite SQLITE_BUSY during parallel integration test teardown"
                    .to_owned(),
                recovery_summary: "Configured busy_timeout=5000ms and isolated TempDir per test"
                    .to_owned(),
                occurrences: 2,
                mined_at: now - ChronoDuration::minutes(9),
                consumed: false,
            },
        ];

        let cand_active = Uuid::new_v4();
        let cand_pending = Uuid::new_v4();
        self.evolution_candidates = vec![
            EvolutionCandidate {
                id: cand_active,
                bot_id: bot1_id,
                parent_candidate_id: None,
                artifact_kind: EvolutionArtifactKind::Skill,
                title: "rust-async-lock-hygiene".to_owned(),
                content: "# Rust Async Lock Hygiene\n\nAlways drop `std::sync::MutexGuard` before `.await` points and verify with `cargo clippy --all-targets -- -D warnings`.".to_owned(),
                hypothesis: "Eliminates repeated clippy::await_holding_lock gate retries in daemon handlers.".to_owned(),
                evidence_summary: "Mined from 3 gate_failure_recovery traces on @architect".to_owned(),
                source_session_id: Some(main1),
                status: EvolutionCandidateStatus::Active,
                pareto_status: ParetoStatus::Frontier,
                library_item_id: Some(lib_rust_id),
                promoted_fact_id: None,
                uses: 12,
                clean_turns: 11,
                error_turns: 1,
                avg_retries: 0.15,
                created_at: now - ChronoDuration::days(2),
                updated_at: now - ChronoDuration::minutes(18),
            },
            EvolutionCandidate {
                id: cand_pending,
                bot_id: bot2_id,
                parent_candidate_id: None,
                artifact_kind: EvolutionArtifactKind::ContextDelta,
                title: "sqlite-isolated-tempdir-tests".to_owned(),
                content: "- Always bind integration SQLite stores to unique `TempDir` paths with `busy_timeout = 5000ms`.".to_owned(),
                hypothesis: "Prevents flaky SQLITE_BUSY failures under parallel `cargo test`.".to_owned(),
                evidence_summary: "Mined from 2 tool_error_recovery traces on @ops".to_owned(),
                source_session_id: Some(main2),
                status: EvolutionCandidateStatus::Candidate,
                pareto_status: ParetoStatus::Unmeasured,
                library_item_id: None,
                promoted_fact_id: None,
                uses: 0,
                clean_turns: 0,
                error_turns: 0,
                avg_retries: 0.0,
                created_at: now - ChronoDuration::minutes(7),
                updated_at: now - ChronoDuration::minutes(7),
            },
        ];

        let camp_id = Uuid::new_v4();
        let var1_id = Uuid::new_v4();
        let var2_id = Uuid::new_v4();
        self.evolution_campaigns = vec![EvolutionCampaign {
            id: camp_id,
            name: "fts5-query-latency".to_owned(),
            bot_id: bot1_id,
            repo_path: "~/hespa/bots/architect".to_owned(),
            objective: "Reduce SQLite FTS5 BM25 recall p99 latency while keeping zero regressions"
                .to_owned(),
            eval_cmd: "cargo test -p hespa-daemon && cargo clippy --all-targets -- -D warnings"
                .to_owned(),
            protected_paths: vec!["tests/".to_owned(), "benches/".to_owned()],
            max_generations: 8,
            current_generation: 2,
            status: EvolutionCampaignStatus::Idle,
            created_at: now - ChronoDuration::hours(4),
            updated_at: now - ChronoDuration::minutes(14),
        }];
        self.evolution_variants = vec![
            EvolutionVariant {
                id: var2_id,
                campaign_id: camp_id,
                parent_variant_id: Some(var1_id),
                generation: 2,
                branch_name: "hespa/evo/fts5-gen-2".to_owned(),
                worktree_path: "~/hespa/worktrees/evo-fts5-gen-2".to_owned(),
                commit_sha: Some("b7e41c9".to_owned()),
                hypothesis: "Reuse prepared FTS5 statement with prefix index and bounded limit."
                    .to_owned(),
                diff_summary: "crates/hespa-daemon/src/db.rs (+28/-11)".to_owned(),
                eval_passed: true,
                score: 0.94,
                duration_ms: 4120,
                pareto_frontier: true,
                cmp_score: 0.96,
                status: EvolutionVariantStatus::Passed,
                eval_output: "42 passed; 0 failed · p99=1.4ms".to_owned(),
                created_at: now - ChronoDuration::minutes(14),
            },
            EvolutionVariant {
                id: var1_id,
                campaign_id: camp_id,
                parent_variant_id: None,
                generation: 1,
                branch_name: "hespa/evo/fts5-gen-1".to_owned(),
                worktree_path: "~/hespa/worktrees/evo-fts5-gen-1".to_owned(),
                commit_sha: Some("91a0f3e".to_owned()),
                hypothesis: "Batch BM25 token normalization outside inner row loop.".to_owned(),
                diff_summary: "crates/hespa-daemon/src/db.rs (+14/-9)".to_owned(),
                eval_passed: true,
                score: 0.86,
                duration_ms: 4680,
                pareto_frontier: false,
                cmp_score: 0.90,
                status: EvolutionVariantStatus::Passed,
                eval_output: "42 passed; 0 failed · p99=1.9ms".to_owned(),
                created_at: now - ChronoDuration::hours(2),
            },
        ];
        self.recompute_evolution_summary();
        self.populate_demo_cockpit();
    }
}

impl AppState {
    /// Demo thread showcasing a foreground subagent with nested steps, a backgrounded
    /// subagent still running after the turn ended, and background shell / Monitor tasks
    /// (one running, one finished, one failed).
    fn populate_demo_subagents(&mut self, sid: Uuid, now: DateTime<Utc>) {
        let start = now - ChronoDuration::minutes(2);
        let mut seq = 0_i64;
        let mut events: Vec<SessionEvent> = Vec::new();
        let mut push = |offset_s: i64, payload: EventPayload| {
            seq += 1;
            events.push(SessionEvent {
                seq,
                session_id: sid,
                ts: start + ChronoDuration::seconds(offset_s),
                payload,
            });
        };
        let step = |parent: &str, event: EventPayload| EventPayload::SubagentActivity {
            parent_tool_use_id: parent.to_owned(),
            event: Box::new(event),
        };
        let started = |task_id: &str,
                       tool: &str,
                       task_type: &str,
                       description: &str,
                       subagent_type: Option<&str>,
                       is_backgrounded: bool| EventPayload::TaskStarted {
            task_id: task_id.to_owned(),
            tool_use_id: Some(tool.to_owned()),
            task_type: task_type.to_owned(),
            description: description.to_owned(),
            subagent_type: subagent_type.map(str::to_owned),
            is_backgrounded,
        };
        let tool_call = |id: &str, name: &str, input: serde_json::Value| EventPayload::ToolCall {
            tool_use_id: id.to_owned(),
            tool_name: name.to_owned(),
            input,
        };
        let tool_result = |id: &str, content: &str| EventPayload::ToolResult {
            tool_use_id: id.to_owned(),
            content: content.to_owned(),
            is_error: false,
        };

        push(
            0,
            EventPayload::UserMessage {
                steered: false,
                delivery_id: Uuid::new_v4(),
                text: "Audit the WebSocket handlers for missing auth checks and run the e2e suite in the background. The sketch shows the flow I expect.".to_owned(),
                // Embedded demo image (see `images::demo_asset`); nothing is read from disk.
                attachments: vec![Attachment::Image {
                    path: "/tmp/hespa-demo/auth-flow.png".to_owned(),
                    media_type: "image/png".to_owned(),
                }],
                origin: None,
            },
        );
        let checklist = |states: [TaskListStatus; 3]| EventPayload::TaskListUpdated {
            items: [
                (
                    "Audit WebSocket auth checks",
                    "Auditing WebSocket auth checks",
                ),
                ("Run the e2e suite", "Running the e2e suite"),
                ("Draft hardening notes", "Drafting hardening notes"),
            ]
            .into_iter()
            .zip(states)
            .map(|((content, active), status)| TaskListItem {
                content: content.to_owned(),
                status,
                active_form: Some(active.to_owned()),
            })
            .collect(),
        };
        push(
            1,
            checklist([
                TaskListStatus::InProgress,
                TaskListStatus::Pending,
                TaskListStatus::Pending,
            ]),
        );
        // Foreground Explore subagent with nested steps.
        push(
            2,
            tool_call(
                "toolu_demo_agent_audit",
                "Agent",
                json!({
                    "description": "Audit WebSocket auth checks",
                    "subagent_type": "Explore",
                    "prompt": "Find every WebSocket handler in crates/hespa-daemon and report which ones skip the Bearer or Origin check."
                }),
            ),
        );
        push(
            2,
            started(
                "a_demo_audit",
                "toolu_demo_agent_audit",
                "local_agent",
                "Audit WebSocket auth checks",
                Some("Explore"),
                false,
            ),
        );
        push(
            3,
            step(
                "toolu_demo_agent_audit",
                EventPayload::AssistantThinking {
                    text: "Locate the upgrade handlers first, then read the auth middleware."
                        .to_owned(),
                    duration_ms: Some(640),
                },
            ),
        );
        push(
            3,
            step(
                "toolu_demo_agent_audit",
                tool_call(
                    "toolu_sub_grep",
                    "Grep",
                    json!({"pattern": "WebSocketUpgrade"}),
                ),
            ),
        );
        push(
            4,
            step(
                "toolu_demo_agent_audit",
                tool_result(
                    "toolu_sub_grep",
                    "crates/hespa-daemon/src/server.rs: 4 matches",
                ),
            ),
        );
        push(
            4,
            step(
                "toolu_demo_agent_audit",
                tool_call(
                    "toolu_sub_read",
                    "Read",
                    json!({"file_path": "crates/hespa-daemon/src/server.rs"}),
                ),
            ),
        );
        push(
            5,
            step(
                "toolu_demo_agent_audit",
                tool_result("toolu_sub_read", "412 lines"),
            ),
        );
        push(
            6,
            step(
                "toolu_demo_agent_audit",
                EventPayload::AssistantText {
                    text: "All 4 handlers call `require_auth` before upgrading; `/hooks/github` verifies its HMAC separately.".to_owned(),
                    thinking_duration_ms: None,
                },
            ),
        );
        push(
            6,
            EventPayload::TaskFinished {
                task_id: "a_demo_audit".to_owned(),
                tool_use_id: Some("toolu_demo_agent_audit".to_owned()),
                status: "completed".to_owned(),
                summary: "All 4 WebSocket handlers enforce Bearer + Origin checks.".to_owned(),
                output_file: None,
                usage: TaskUsage {
                    total_tokens: Some(11_240),
                    tool_uses: Some(2),
                    duration_ms: Some(4_100),
                },
            },
        );
        push(
            6,
            tool_result(
                "toolu_demo_agent_audit",
                "All 4 WebSocket handlers enforce Bearer + Origin checks.\n- /ws: require_auth + Origin allowlist\n- /mcp: Bearer token\n- /hooks/github: HMAC signature",
            ),
        );
        // Background shell commands (one completes, one fails after the turn).
        push(
            7,
            tool_call(
                "toolu_demo_bg_e2e",
                "Bash",
                json!({"command": "cargo test -p hespa-daemon --test e2e", "run_in_background": true}),
            ),
        );
        push(
            7,
            started(
                "b_demo_e2e",
                "toolu_demo_bg_e2e",
                "local_bash",
                "Run daemon e2e suite",
                None,
                true,
            ),
        );
        push(
            7,
            tool_result(
                "toolu_demo_bg_e2e",
                "Command running in background with ID: b_demo_e2e",
            ),
        );
        push(
            8,
            tool_call(
                "toolu_demo_bg_docs",
                "Bash",
                json!({"command": "pnpm lint:docs", "run_in_background": true}),
            ),
        );
        push(
            8,
            started(
                "b_demo_docs",
                "toolu_demo_bg_docs",
                "local_bash",
                "Lint documentation",
                None,
                true,
            ),
        );
        push(
            8,
            tool_result(
                "toolu_demo_bg_docs",
                "Command running in background with ID: b_demo_docs",
            ),
        );
        // Backgrounded general-purpose subagent still running after the turn.
        push(
            9,
            tool_call(
                "toolu_demo_agent_notes",
                "Agent",
                json!({
                    "description": "Draft auth hardening notes",
                    "subagent_type": "general-purpose",
                    "prompt": "Draft short hardening notes for the WebSocket auth layer.",
                    "run_in_background": true
                }),
            ),
        );
        push(
            9,
            started(
                "a_demo_notes",
                "toolu_demo_agent_notes",
                "local_agent",
                "Draft auth hardening notes",
                Some("general-purpose"),
                true,
            ),
        );
        push(
            9,
            tool_result(
                "toolu_demo_agent_notes",
                "Async agent launched successfully.",
            ),
        );
        push(
            10,
            step(
                "toolu_demo_agent_notes",
                tool_call(
                    "toolu_sub_notes_read",
                    "Read",
                    json!({"file_path": "SECURITY.md"}),
                ),
            ),
        );
        push(
            11,
            step(
                "toolu_demo_agent_notes",
                tool_result("toolu_sub_notes_read", "86 lines"),
            ),
        );
        push(
            12,
            step(
                "toolu_demo_agent_notes",
                tool_call("toolu_sub_notes_grep", "Grep", json!({"pattern": "Origin"})),
            ),
        );
        // Monitor watching the e2e log.
        push(
            12,
            tool_call(
                "toolu_demo_monitor",
                "Monitor",
                json!({"command": "tail -f target/e2e.log", "description": "Watch e2e log for failures"}),
            ),
        );
        push(
            12,
            started(
                "b_demo_monitor",
                "toolu_demo_monitor",
                "local_bash",
                "Watch e2e log for failures",
                None,
                true,
            ),
        );
        push(12, tool_result("toolu_demo_monitor", "Monitor started."));
        push(
            13,
            EventPayload::AssistantText {
                text: "No auth gaps: every WebSocket route is guarded. The e2e suite, a log monitor, and a notes subagent keep running in the background — `/tasks` shows their progress.".to_owned(),
                thinking_duration_ms: Some(820),
            },
        );
        push(
            14,
            EventPayload::TurnComplete {
                usage: TurnUsage {
                    context: None,
                    input_tokens: 42,
                    output_tokens: 318,
                    cache_read_tokens: 31_200,
                    cache_creation_tokens: 1_140,
                    thinking_tokens: 96,
                    cost_usd: 0.031,
                    duration_ms: 14_200,
                },
                is_error: false,
                result_text: None,
            },
        );
        push(
            16,
            EventPayload::TaskFinished {
                task_id: "b_demo_docs".to_owned(),
                tool_use_id: Some("toolu_demo_bg_docs".to_owned()),
                status: "failed".to_owned(),
                summary: "Background command \"Lint documentation\" failed (exit code 1)"
                    .to_owned(),
                output_file: None,
                usage: TaskUsage {
                    total_tokens: None,
                    tool_uses: None,
                    duration_ms: Some(1_200),
                },
            },
        );
        push(
            21,
            EventPayload::TaskFinished {
                task_id: "b_demo_e2e".to_owned(),
                tool_use_id: Some("toolu_demo_bg_e2e".to_owned()),
                status: "completed".to_owned(),
                summary: "Background command \"Run daemon e2e suite\" completed (exit code 0)"
                    .to_owned(),
                output_file: None,
                usage: TaskUsage {
                    total_tokens: None,
                    tool_uses: None,
                    duration_ms: Some(14_000),
                },
            },
        );
        push(
            22,
            checklist([
                TaskListStatus::Completed,
                TaskListStatus::Completed,
                TaskListStatus::InProgress,
            ]),
        );
        push(
            23,
            tool_call(
                "toolu_demo_screenshot",
                "mcp__browser__screenshot",
                json!({ "url": "http://127.0.0.1:7420/" }),
            ),
        );
        push(24, tool_result("toolu_demo_screenshot", ""));
        let screenshot_bytes =
            crate::images::demo_asset("image-1a2b3c4d.png").map_or(0, |bytes| bytes.len() as u64);
        push(
            24,
            EventPayload::ToolImage {
                tool_use_id: "toolu_demo_screenshot".to_owned(),
                media_type: "image/png".to_owned(),
                width: Some(320),
                height: Some(200),
                size_bytes: screenshot_bytes,
                file: Some(DeliverableFile {
                    id: "demo-image".to_owned(),
                    path: "/tmp/hespa-demo/image-1a2b3c4d.png".to_owned(),
                    filename: "image-1a2b3c4d.png".to_owned(),
                    kind: DeliverableKind::Image,
                    mime_type: "image/png".to_owned(),
                    size_bytes: screenshot_bytes,
                }),
                data_base64: None,
            },
        );
        self.events_by_session.insert(sid, events);

        let started_ms = |secs_ago: i64| {
            u64::try_from((now - ChronoDuration::seconds(secs_ago)).timestamp_millis()).ok()
        };
        self.tasks_by_session.insert(
            sid,
            SessionTasks {
                running: vec![
                    RunningTask {
                        task_id: "a_demo_notes".to_owned(),
                        tool_use_id: Some("toolu_demo_agent_notes".to_owned()),
                        task_type: "local_agent".to_owned(),
                        description: "Draft auth hardening notes".to_owned(),
                        subagent_type: Some("general-purpose".to_owned()),
                        is_backgrounded: true,
                        started_at_ms: started_ms(111),
                        activity: Some("Searching SECURITY.md for Origin rules".to_owned()),
                        last_tool_name: Some("Grep".to_owned()),
                        usage: TaskUsage {
                            total_tokens: Some(5_820),
                            tool_uses: Some(2),
                            duration_ms: Some(9_400),
                        },
                    },
                    RunningTask {
                        task_id: "b_demo_monitor".to_owned(),
                        tool_use_id: Some("toolu_demo_monitor".to_owned()),
                        task_type: "local_bash".to_owned(),
                        description: "Watch e2e log for failures".to_owned(),
                        subagent_type: None,
                        is_backgrounded: true,
                        started_at_ms: started_ms(108),
                        activity: None,
                        last_tool_name: None,
                        usage: TaskUsage::default(),
                    },
                ],
                progress: std::collections::HashMap::new(),
                snapshot_seen: true,
                unlisted_active: 0,
            },
        );
    }
}

/// Realistic multi-line `cargo test` output for the demo thread (long enough that the
/// tool card shows "+N more lines" and the full-output pager has something to page).
fn demo_cargo_test_output() -> String {
    const TESTS: [&str; 24] = [
        "config::tests::defaults_round_trip",
        "config::tests::env_overrides_data_dir",
        "db::tests::wal_mode_is_enabled",
        "db::tests::migrations_are_idempotent",
        "db::tests::single_writer_lock",
        "events::tests::seq_is_monotonic",
        "events::tests::replay_from_cursor",
        "mcp::tests::loopback_route_registered",
        "mcp::tests::rejects_non_loopback_peer",
        "mcp::tests::lists_workspace_tools",
        "memory::tests::fts_search_ranks_recent_first",
        "memory::tests::remember_dedupes_facts",
        "permissions::tests::allow_always_persists_rule",
        "permissions::tests::reject_reason_forwarded",
        "server::tests::health_reports_version",
        "server::tests::websocket_handshake",
        "server::tests::serves_embedded_pwa",
        "sessions::tests::fork_copies_history",
        "sessions::tests::rename_and_pin",
        "sessions::tests::archive_hides_from_sidebar",
        "tasks::tests::unified_task_list_merges_sources",
        "webhooks::tests::hmac_signature_verified",
        "worktree::tests::creates_isolated_branch",
        "worktree::tests::merge_fast_forwards",
    ];
    let mut out = format!("running {} tests\n", TESTS.len());
    for name in TESTS {
        out.push_str("test ");
        out.push_str(name);
        out.push_str(" ... ok\n");
    }
    out.push_str("\ntest result: ok. 24 passed; 0 failed; 0 ignored; finished in 0.42s");
    out
}

/// Sample usage limits for every demo engine (Quota modal and header gauge).
fn demo_engine_quotas(now: i64) -> Vec<EngineQuota> {
    let window =
        |key: &str, label: &str, used: f64, resets_in: i64, source: QuotaSource| QuotaWindow {
            key: key.to_owned(),
            label: label.to_owned(),
            used_pct: Some(used),
            resets_at: Some(now + resets_in),
            limited: false,
            source,
            observed_at: now - 120,
            stale: false,
        };
    vec![
        EngineQuota {
            engine: EngineKind::ClaudeCode,
            windows: vec![
                window("five_hour", "5-hour", 38.0, 2 * 3_600, QuotaSource::Stream),
                window("seven_day", "weekly", 24.0, 3 * 86_400, QuotaSource::Stream),
                window(
                    "seven_day_opus",
                    "Opus weekly",
                    61.0,
                    3 * 86_400,
                    QuotaSource::Stream,
                ),
            ],
            status: QuotaStatus::Ok,
            reported: true,
            observed_at: Some(now - 120),
            ..EngineQuota::default()
        },
        EngineQuota {
            engine: EngineKind::Codex,
            account: Some("plus".to_owned()),
            windows: vec![
                window("codex:primary", "5-hour", 84.0, 3_000, QuotaSource::Read),
                window(
                    "codex:secondary",
                    "weekly",
                    47.0,
                    4 * 86_400,
                    QuotaSource::Read,
                ),
            ],
            status: QuotaStatus::Near,
            reported: true,
            can_refresh: true,
            observed_at: Some(now - 120),
            ..EngineQuota::default()
        },
        EngineQuota {
            engine: EngineKind::Antigravity,
            windows: vec![
                window(
                    "gemini-5h",
                    "Gemini Models 5-hour",
                    12.0,
                    4 * 3_600,
                    QuotaSource::Read,
                ),
                window(
                    "gemini-weekly",
                    "Gemini Models weekly",
                    57.0,
                    2 * 86_400,
                    QuotaSource::Read,
                ),
                window(
                    "3p-weekly",
                    "Claude and GPT models weekly",
                    50.0,
                    2 * 86_400,
                    QuotaSource::Read,
                ),
            ],
            status: QuotaStatus::Ok,
            reported: true,
            can_refresh: true,
            observed_at: Some(now - 120),
            ..EngineQuota::default()
        },
        EngineQuota {
            engine: EngineKind::Acp,
            ..EngineQuota::default()
        },
    ]
}

/// Demo-mode restore preview: two files the restore would change.
pub(crate) fn demo_rewind_preview(checkpoint_id: Uuid) -> super::RewindPreviewState {
    let file = |path: &str, status: &str, additions: u32, deletions: u32, patch: &str| {
        hespa_proto::WorktreeDiffFile {
            path: path.to_owned(),
            status: status.to_owned(),
            additions,
            deletions,
            patch: patch.to_owned(),
        }
    };
    super::RewindPreviewState {
        checkpoint_id,
        result: Ok((
            "~/projects/demo-app".to_owned(),
            vec![
                file(
                    "src/server.rs",
                    "M",
                    3,
                    11,
                    "@@ -40,11 +40,3 @@\n-    let pool = Pool::new(16);\n+    let pool = Pool::new(4);\n",
                ),
                file("src/cache.rs", "D", 0, 42, ""),
            ],
        )),
    }
}
