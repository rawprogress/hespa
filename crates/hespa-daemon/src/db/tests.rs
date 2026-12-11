use std::fs;

use chrono::Utc;
use hespa_proto::{
    Attachment, AuthMode, CreateBotSpec, CreateJobSpec, CreateLibraryItemSpec, EngineKind,
    EventPayload, InboxMode, JobKind, JobTarget, KanbanStatus, KanbanWorkspaceMode,
    LibraryItemKind, PermissionMode, ProposalStatus, QuotaPolicy, ReasoningEffort, TurnUsage,
    UpdateBotSpec,
};
use rusqlite::{Connection, params};
use uuid::Uuid;

use super::{CreateKanbanSpec, DbError, Store, USER_CORE_MAX_BYTES, migrations, persona_filename};

/// True when a `backups/pre-migrate-v<n>-<ts>/hespa.db` snapshot exists in `data_dir`.
fn has_pre_migration_backup(data_dir: &std::path::Path) -> bool {
    fs::read_dir(data_dir.join("backups"))
        .map(|entries| {
            entries.filter_map(Result::ok).any(|e| {
                e.file_name().to_string_lossy().starts_with("pre-migrate-v")
                    && e.path().join("hespa.db").is_file()
            })
        })
        .unwrap_or(false)
}

fn schema_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn migration_step_failure_rolls_back_the_whole_step() {
    let conn = Connection::open_in_memory().unwrap();
    migrations::apply_step(&conn, 1, "CREATE TABLE a (x INTEGER);").unwrap();
    assert_eq!(schema_version(&conn), 1);

    // The first statement succeeds, the second one fails: nothing of step 2 may remain.
    let err = migrations::apply_step(
        &conn,
        2,
        "CREATE TABLE b (y INTEGER); INSERT INTO a VALUES (1); ALTER TABLE missing ADD COLUMN z;",
    )
    .unwrap_err();
    assert!(
        matches!(err, DbError::Migration { version: 2, .. }),
        "{err}"
    );
    assert!(
        conn.is_autocommit(),
        "failed step must not leave a transaction open"
    );
    assert_eq!(schema_version(&conn), 1);
    let b_exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(b_exists, 0);
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM a", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);

    // A later retry of the same step still works.
    migrations::apply_step(&conn, 2, "CREATE TABLE b (y INTEGER);").unwrap();
    assert_eq!(schema_version(&conn), 2);
}

#[test]
fn pending_migration_writes_pre_migration_backup_of_old_schema() {
    let tmp = tempfile::tempdir().unwrap();
    {
        let store = Store::open(tmp.path()).unwrap();
        store
            .lock_conn()
            .execute_batch("PRAGMA user_version = 12;")
            .unwrap();
    }
    let store = Store::open(tmp.path()).unwrap();
    assert_eq!(
        schema_version(&store.lock_conn()),
        migrations::CURRENT_SCHEMA_VERSION
    );
    let backup_dir = fs::read_dir(tmp.path().join("backups"))
        .unwrap()
        .filter_map(Result::ok)
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("pre-migrate-v12-")
        })
        .expect("pre-migrate-v12 backup dir")
        .path();
    let snap = Connection::open(backup_dir.join("hespa.db")).unwrap();
    assert_eq!(schema_version(&snap), 12);
}

#[test]
fn failing_pre_migration_backup_aborts_startup_without_migrating() {
    let tmp = tempfile::tempdir().unwrap();
    {
        let store = Store::open(tmp.path()).unwrap();
        store
            .lock_conn()
            .execute_batch("PRAGMA user_version = 12;")
            .unwrap();
    }
    // A regular file where the backups directory belongs makes the snapshot fail.
    fs::write(tmp.path().join("backups"), b"not a directory").unwrap();
    let err = Store::open(tmp.path()).unwrap_err();
    assert!(
        matches!(err, DbError::PreMigrationBackup { version: 12, .. }),
        "{err}"
    );
    let conn = Connection::open(tmp.path().join("hespa.db")).unwrap();
    assert_eq!(schema_version(&conn), 12, "schema must stay untouched");
}

#[test]
fn fresh_database_needs_no_pre_migration_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let _store = Store::open(tmp.path()).unwrap();
    assert!(!has_pre_migration_backup(tmp.path()));
}

#[test]
fn single_owner_lock_rejects_second_daemon() {
    let tmp = tempfile::tempdir().unwrap();
    let _store1 = Store::open(tmp.path()).unwrap();
    let err = Store::open(tmp.path()).unwrap_err();
    assert!(matches!(err, DbError::AlreadyLocked(_)));
}

#[test]
fn bot_events_fts_and_idempotent_inbox() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("bot-a");
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "coder".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Pragmatic Rust engineer.".to_owned(),
            model: Some("opus".to_owned()),
            effort: ReasoningEffort::High,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert_eq!(bot.effort, ReasoningEffort::High);
    assert_eq!(store.get_bot(bot.id).unwrap().effort, ReasoningEffort::High);

    assert!(ws.join("CLAUDE.md").exists());

    let delivery = Uuid::new_v4();
    assert!(
        store
            .enqueue_inbox(main.id, delivery, "build parser", InboxMode::Queue, &[])
            .unwrap()
            .is_some()
    );
    // Duplicate delivery_id is ignored idempotently.
    assert!(
        store
            .enqueue_inbox(main.id, delivery, "build parser", InboxMode::Queue, &[])
            .unwrap()
            .is_none()
    );

    let ev = store
        .append_event(
            main.id,
            bot.id,
            EventPayload::AssistantText {
                text: "Implemented deterministic stream-json parser.".to_owned(),
                thinking_duration_ms: None,
            },
        )
        .unwrap();
    assert_eq!(ev.seq, 1);

    let hits = store
        .search_history("deterministic", Some(bot.id), 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].seq, 1);

    // Punctuated queries (hyphens / quotes) gracefully fall back instead of failing FTS5 syntax.
    let hyphen_hits = store
        .search_history("stream-json", Some(bot.id), 10)
        .unwrap();
    assert_eq!(hyphen_hits.len(), 1);
    assert_eq!(hyphen_hits[0].seq, 1);
}

#[test]
fn migrate_v1_to_v2_creates_backup_and_new_tables() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("hespa.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE bots (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                engine TEXT NOT NULL,
                model TEXT,
                auth_mode_json TEXT NOT NULL,
                workspace_path TEXT NOT NULL,
                persona TEXT NOT NULL,
                permissions TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                engine_session_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                parent_id TEXT,
                unread_count INTEGER NOT NULL DEFAULT 0,
                last_seq INTEGER NOT NULL DEFAULT 0,
                engine_started INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                ts TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                UNIQUE(session_id, seq)
            );
            CREATE VIRTUAL TABLE events_fts USING fts5(
                session_id UNINDEXED, bot_id UNINDEXED, seq UNINDEXED, ts UNINDEXED, content
            );
            CREATE TABLE inbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                delivery_id TEXT NOT NULL UNIQUE,
                text TEXT NOT NULL,
                mode TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                attempts INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            PRAGMA user_version = 1;
            ",
        )
        .unwrap();
    }

    let store = Store::open(tmp.path()).unwrap();

    // Backup file should exist from v1 -> v2 upgrade.
    let has_backup = has_pre_migration_backup(tmp.path());
    assert!(has_backup, "expected pre-migration backup file");

    // Schema version must now be 6 and all v2..v6 tables operational.
    let version: i64 = store
        .lock_conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, migrations::CURRENT_SCHEMA_VERSION);
    assert!(store.list_jobs(None).unwrap().is_empty());
    assert!(store.list_postfach(false).unwrap().is_empty());
    assert!(store.list_proposals().unwrap().is_empty());
    assert!(store.list_library().unwrap().is_empty());
    assert!(store.list_hosts().unwrap().is_empty());
    assert!(store.list_rooms().unwrap().is_empty());
    assert!(store.list_audit(None, None, 10).unwrap().is_empty());
}

#[test]
fn update_bot_respects_hand_edited_claude_md() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("bot-edit");
    let (bot, _) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "editor".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Initial persona".to_owned(),
            model: Some("sonnet".to_owned()),
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })
        .unwrap();

    // 1. Untouched CLAUDE.md updates when persona changes.
    let updated = store
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                acp: None,
                engine: Some(EngineKind::Codex),
                persona: Some("Updated persona".to_owned()),
                model: Some(None),
                effort: Some(ReasoningEffort::XHigh),
                permissions: Some(PermissionMode::AcceptEdits),
                auth_mode: None,
                isolated_profile: None,
                force_persona: false,
            },
        )
        .unwrap();
    assert_eq!(updated.engine, EngineKind::Codex);
    assert_eq!(updated.persona, "Updated persona");
    assert_eq!(updated.model, None);
    assert_eq!(updated.effort, ReasoningEffort::XHigh);
    assert_eq!(updated.permissions, PermissionMode::AcceptEdits);
    let md_after_first = fs::read_to_string(ws.join("CLAUDE.md")).unwrap();
    assert!(md_after_first.contains("Updated persona"));

    // 2. Hand-edited CLAUDE.md is preserved across subsequent persona updates.
    let custom_md = "# Custom User Notes\nDo not clobber me.\n";
    fs::write(ws.join("CLAUDE.md"), custom_md).unwrap();
    store
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                persona: Some("Third persona".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(fs::read_to_string(ws.join("CLAUDE.md")).unwrap(), custom_md);
}

#[test]
fn create_and_update_bot_seeds_agents_md_for_antigravity_and_codex() {
    assert_eq!(persona_filename(EngineKind::ClaudeCode), "CLAUDE.md");
    assert_eq!(persona_filename(EngineKind::Codex), "AGENTS.md");
    assert_eq!(persona_filename(EngineKind::Antigravity), "AGENTS.md");
    assert_eq!(persona_filename(EngineKind::Gemini), "GEMINI.md");

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();

    // 1. Antigravity bot seeds AGENTS.md (not CLAUDE.md) and respects hand edits.
    let ws_agy = tmp.path().join("bot-agy");
    let (agy_bot, _) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "agy-helper".to_owned(),
            engine: EngineKind::Antigravity,
            workspace_path: ws_agy.to_string_lossy().into_owned(),
            persona: "Antigravity specialist".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert!(ws_agy.join("AGENTS.md").exists());
    assert!(!ws_agy.join("CLAUDE.md").exists());
    assert!(
        fs::read_to_string(ws_agy.join("AGENTS.md"))
            .unwrap()
            .contains("Antigravity specialist")
    );

    store
        .update_bot(
            agy_bot.id,
            &UpdateBotSpec {
                persona: Some("Updated Antigravity persona".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        fs::read_to_string(ws_agy.join("AGENTS.md"))
            .unwrap()
            .contains("Updated Antigravity persona")
    );

    let custom_agents = "# Hand-edited AGENTS.md\nKeep this intact.\n";
    fs::write(ws_agy.join("AGENTS.md"), custom_agents).unwrap();
    store
        .update_bot(
            agy_bot.id,
            &UpdateBotSpec {
                persona: Some("Should not overwrite".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(ws_agy.join("AGENTS.md")).unwrap(),
        custom_agents
    );

    // 2. Codex bot seeds AGENTS.md (not CLAUDE.md).
    let ws_codex = tmp.path().join("bot-codex");
    store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "codex-helper".to_owned(),
            engine: EngineKind::Codex,
            workspace_path: ws_codex.to_string_lossy().into_owned(),
            persona: "Codex specialist".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert!(ws_codex.join("AGENTS.md").exists());
    assert!(!ws_codex.join("CLAUDE.md").exists());
    assert!(
        fs::read_to_string(ws_codex.join("AGENTS.md"))
            .unwrap()
            .contains("Codex specialist")
    );

    // 3. Gemini bot seeds GEMINI.md.
    let ws_gemini = tmp.path().join("bot-gemini");
    store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "gemini-helper".to_owned(),
            engine: EngineKind::Gemini,
            workspace_path: ws_gemini.to_string_lossy().into_owned(),
            persona: "Gemini specialist".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert!(ws_gemini.join("GEMINI.md").exists());
    assert!(!ws_gemini.join("CLAUDE.md").exists());

    // 4. Switching engine (without editing persona) seeds the new engine's file if absent,
    //    and preserves an already hand-edited target file.
    let ws_switch = tmp.path().join("bot-switch");
    let (switch_bot, _) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "switcher".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws_switch.to_string_lossy().into_owned(),
            persona: "Portable engineer".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert!(ws_switch.join("CLAUDE.md").exists());
    assert!(!ws_switch.join("AGENTS.md").exists());

    store
        .update_bot(
            switch_bot.id,
            &UpdateBotSpec {
                engine: Some(EngineKind::Antigravity),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(ws_switch.join("AGENTS.md").exists());
    assert!(
        fs::read_to_string(ws_switch.join("AGENTS.md"))
            .unwrap()
            .contains("Portable engineer")
    );

    let custom_gemini = "# Custom GEMINI.md\n";
    fs::write(ws_switch.join("GEMINI.md"), custom_gemini).unwrap();
    store
        .update_bot(
            switch_bot.id,
            &UpdateBotSpec {
                engine: Some(EngineKind::Gemini),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(ws_switch.join("GEMINI.md")).unwrap(),
        custom_gemini
    );
}

#[test]
fn user_core_proposal_approval_and_4kb_budget_rejection() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("bot-core");
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "archivist".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Archivist".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // Approve a small preference -> appended with provenance comment.
    let p1 = store
        .create_proposal(
            bot.id,
            Some(main.id),
            "- Always prefer Rust 2024 idioms.",
            "User repeated this preference three times.",
        )
        .unwrap();
    assert_eq!(p1.status, ProposalStatus::Pending);

    let approved = store.resolve_proposal(p1.id, true).unwrap();
    assert_eq!(approved.status, ProposalStatus::Approved);
    let user_md = fs::read_to_string(store.shared_user_md_path()).unwrap();
    assert!(user_md.contains("<!-- approved from bot archivist on "));
    assert!(user_md.contains("- Always prefer Rust 2024 idioms."));

    // Propose an oversized block that exceeds 4,096 bytes -> rejected with budget error.
    let huge = "x".repeat(USER_CORE_MAX_BYTES);
    let p2 = store
        .create_proposal(bot.id, Some(main.id), &huge, "Too big")
        .unwrap();
    let err = store.resolve_proposal(p2.id, true).unwrap_err();
    assert!(matches!(err, DbError::UserCoreBudgetExceeded { .. }));

    // Proposal remains pending after budget failure, and USER.md was not bloated.
    assert_eq!(
        store.get_proposal(p2.id).unwrap().status,
        ProposalStatus::Pending
    );
    assert!(
        fs::read_to_string(store.shared_user_md_path())
            .unwrap()
            .len()
            <= USER_CORE_MAX_BYTES
    );

    // Rejecting works cleanly.
    let rejected = store.resolve_proposal(p2.id, false).unwrap();
    assert_eq!(rejected.status, ProposalStatus::Rejected);
}

#[test]
fn jobs_postfach_library_and_hosts_crud() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("bot-ops");
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "ops".to_owned(),
            engine: EngineKind::Gemini,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Ops".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert_eq!(store.get_bot(bot.id).unwrap().engine, EngineKind::Gemini);

    let agy_ws = tmp.path().join("bot-agy");
    let (agy_bot, _) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "agy-ops".to_owned(),
            engine: EngineKind::Antigravity,
            workspace_path: agy_ws.to_string_lossy().into_owned(),
            persona: "Antigravity".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert_eq!(
        store.get_bot(agy_bot.id).unwrap().engine,
        EngineKind::Antigravity
    );

    // Jobs + webhook lookup
    let webhook = store
        .create_job(&CreateJobSpec {
            bot_id: bot.id,
            name: "ci-hook".to_owned(),
            kind: JobKind::Webhook,
            spec: "github-ci".to_owned(),
            prompt: "Inspect CI failure".to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: QuotaPolicy::SkipWhenHigh,
            action: hespa_proto::JobAction::default(),
            delivery: hespa_proto::JobDelivery::default(),
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
        .unwrap();
    let secret = webhook.webhook_secret.as_deref().unwrap();
    assert!(
        store
            .get_job_by_webhook(webhook.id, secret)
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_job_by_webhook(webhook.id, "wrong")
            .unwrap()
            .is_none()
    );

    let toggled = store.toggle_job(webhook.id, false).unwrap();
    assert!(!toggled.enabled);
    assert!(
        store
            .get_job_by_webhook(webhook.id, secret)
            .unwrap()
            .is_none()
    );

    // Postfach
    let pf = store
        .add_postfach(bot.id, Some(main.id), "Nightly Check", "All tests green")
        .unwrap();
    assert_eq!(store.list_postfach(true).unwrap().len(), 1);
    let read_pf = store.mark_postfach_read(pf.id).unwrap();
    assert!(read_pf.read);
    assert!(store.list_postfach(true).unwrap().is_empty());

    // Library
    let skill = store
        .create_library_item(&CreateLibraryItemSpec {
            kind: LibraryItemKind::Skill,
            name: "code-review".to_owned(),
            description: "Review checklist".to_owned(),
            content: "# Review\nCheck edge cases.".to_owned(),
        })
        .unwrap();
    store.assign_library_item(bot.id, skill.id, true).unwrap();
    assert_eq!(store.list_bot_library_ids(bot.id).unwrap(), vec![skill.id]);
    assert_eq!(store.list_bot_library_items(bot.id).unwrap().len(), 1);

    // Hosts
    let host = store
        .add_host(
            "mac-mini",
            "ws://mac-mini.ts.net:7420/ws",
            Some("mac-mini.ts.net"),
        )
        .unwrap();
    assert_eq!(store.list_hosts().unwrap().len(), 1);
    store.remove_host(host.id).unwrap();
    assert!(store.list_hosts().unwrap().is_empty());
}

#[test]
fn migrate_v2_to_v3_adds_columns_preserves_data_and_creates_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("hespa.db");
    let bot_id = Uuid::new_v4();
    let main_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let now = Utc::now().to_rfc3339();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE bots (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                engine TEXT NOT NULL,
                model TEXT,
                auth_mode_json TEXT NOT NULL,
                workspace_path TEXT NOT NULL,
                persona TEXT NOT NULL,
                permissions TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                engine_session_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                parent_id TEXT,
                unread_count INTEGER NOT NULL DEFAULT 0,
                last_seq INTEGER NOT NULL DEFAULT 0,
                engine_started INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                ts TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                UNIQUE(session_id, seq)
            );
            CREATE VIRTUAL TABLE events_fts USING fts5(
                session_id UNINDEXED, bot_id UNINDEXED, seq UNINDEXED, ts UNINDEXED, content
            );
            CREATE TABLE inbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                delivery_id TEXT NOT NULL UNIQUE,
                text TEXT NOT NULL,
                mode TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                attempts INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE TABLE jobs (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                spec TEXT NOT NULL,
                prompt TEXT NOT NULL,
                target TEXT NOT NULL,
                active_hours TEXT,
                idle_only INTEGER NOT NULL DEFAULT 0,
                enabled INTEGER NOT NULL DEFAULT 1,
                webhook_secret TEXT,
                next_run_at TEXT,
                last_run_at TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE postfach (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                read INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE TABLE user_core_proposals (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                proposed_text TEXT NOT NULL,
                reason TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                created_at TEXT NOT NULL
            );
            CREATE TABLE library_items (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(kind, name)
            );
            CREATE TABLE bot_library (
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                item_id TEXT NOT NULL REFERENCES library_items(id) ON DELETE CASCADE,
                assigned_at TEXT NOT NULL,
                PRIMARY KEY (bot_id, item_id)
            );
            CREATE TABLE hosts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                ws_url TEXT NOT NULL,
                tailscale_name TEXT,
                created_at TEXT NOT NULL
            );
            PRAGMA user_version = 2;
            ",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO bots (id, name, engine, model, auth_mode_json, workspace_path, persona, permissions, created_at)
             VALUES (?1, 'legacy', 'codex', NULL, '{\"kind\":\"subscription\"}', '/tmp/legacy', '', '\"bypassPermissions\"', ?2)",
            params![bot_id.to_string(), now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, bot_id, kind, engine_session_id, title, status, parent_id, unread_count, last_seq, engine_started, created_at, updated_at)
             VALUES (?1, ?2, 'main', ?3, 'Main', 'idle', NULL, 0, 0, 0, ?4, ?4)",
            params![main_id.to_string(), bot_id.to_string(), Uuid::new_v4().to_string(), now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO jobs (id, bot_id, name, kind, spec, prompt, target, active_hours, idle_only, enabled, webhook_secret, next_run_at, last_run_at, created_at)
             VALUES (?1, ?2, 'legacy-beat', 'heartbeat', '300', 'Check', 'thread', NULL, 0, 1, NULL, NULL, NULL, ?3)",
            params![job_id.to_string(), bot_id.to_string(), now],
        )
        .unwrap();
    }

    let store = Store::open(tmp.path()).unwrap();

    let has_backup = has_pre_migration_backup(tmp.path());
    assert!(
        has_backup,
        "expected timestamped backup before v2->v3 migration"
    );

    let version: i64 = store
        .lock_conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, migrations::CURRENT_SCHEMA_VERSION);

    let bot = store.get_bot(bot_id).unwrap();
    assert_eq!(bot.engine, EngineKind::Codex);
    assert_eq!(bot.effort, ReasoningEffort::Default);
    let session = store.get_session(main_id).unwrap();
    assert_eq!(session.worktree_path, None);
    assert_eq!(store.fork_from_engine_session_id(main_id).unwrap(), None);

    let job = store.get_job(job_id).unwrap();
    assert_eq!(job.pre_check_cmd, None);
    assert_eq!(job.quota_policy, QuotaPolicy::SkipWhenHigh);
}

#[test]
fn fork_session_worktree_attachments_and_quota_stats() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("bot-v3");
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "v3bot".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Engineer".to_owned(),
            model: Some("opus".to_owned()),
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // Thread with worktree_path
    let wt_thread = store
        .create_thread_with_worktree(bot.id, "Feature A", Some("/tmp/wt-feature-a"))
        .unwrap();
    assert_eq!(
        wt_thread.worktree_path.as_deref(),
        Some("/tmp/wt-feature-a")
    );

    // Fork session stores parent engine_session_id
    let forked = store
        .create_forked_session(main.id, "Alt Experiment")
        .unwrap();
    assert_eq!(forked.parent_id, Some(main.id));
    assert_ne!(forked.engine_session_id, main.engine_session_id);
    assert_eq!(
        store.fork_from_engine_session_id(forked.id).unwrap(),
        Some(main.engine_session_id)
    );

    // Inbox attachments roundtrip
    let att = vec![Attachment::Image {
        path: "/tmp/shot.png".to_owned(),
        media_type: "image/png".to_owned(),
    }];
    let delivery = Uuid::new_v4();
    let enqueued = store
        .enqueue_inbox(
            main.id,
            delivery,
            "Inspect screenshot",
            InboxMode::Queue,
            &att,
        )
        .unwrap()
        .unwrap();
    assert_eq!(enqueued.attachments, att);
    let claimed = store.claim_next_inbox(main.id).unwrap().unwrap();
    assert_eq!(claimed.attachments, att);

    // Quota stats from TurnComplete events
    store
        .append_event(
            main.id,
            bot.id,
            EventPayload::TurnComplete {
                usage: TurnUsage {
                    context: None,
                    input_tokens: 100,
                    output_tokens: 50,
                    cache_read_tokens: 400,
                    cache_creation_tokens: 0,
                    thinking_tokens: 0,
                    cost_usd: 0.12,
                    duration_ms: 900,
                },
                is_error: false,
                result_text: Some("done".to_owned()),
            },
        )
        .unwrap();
    store
        .append_event(
            wt_thread.id,
            bot.id,
            EventPayload::TurnComplete {
                usage: TurnUsage {
                    context: None,
                    input_tokens: 100,
                    output_tokens: 25,
                    cache_read_tokens: 400,
                    cache_creation_tokens: 0,
                    thinking_tokens: 0,
                    cost_usd: 0.08,
                    duration_ms: 400,
                },
                is_error: false,
                result_text: None,
            },
        )
        .unwrap();

    let stats = store.compute_quota_stats(80.0, Some(42.5)).unwrap();
    assert_eq!(stats.utilization_pct, Some(42.5));
    assert!((stats.throttle_pct - 80.0).abs() < 1e-6);
    assert!((stats.total_cost_usd - 0.20).abs() < 1e-6);
    // cache_read = 800, denom = 200 + 800 = 1000 => 0.80
    assert!((stats.cache_hit_ratio - 0.80).abs() < 1e-6);
    assert_eq!(stats.bot_costs.len(), 1);
    assert_eq!(stats.bot_costs[0].bot_name, "v3bot");
    assert_eq!(stats.bot_costs[0].turns, 2);
    assert_eq!(stats.bot_costs[0].input_tokens, 200);
    assert_eq!(stats.bot_costs[0].output_tokens, 75);
    assert_eq!(stats.bot_costs[0].cache_read_tokens, 800);
}

#[test]
fn migrate_v3_to_v4_creates_backup_and_supports_rooms_checkpoints_audit() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("hespa.db");
    let bot_id = Uuid::new_v4();
    let main_id = Uuid::new_v4();
    let now = Utc::now().to_rfc3339();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE bots (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                engine TEXT NOT NULL,
                model TEXT,
                auth_mode_json TEXT NOT NULL,
                workspace_path TEXT NOT NULL,
                persona TEXT NOT NULL,
                permissions TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                engine_session_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                parent_id TEXT,
                worktree_path TEXT,
                fork_from_engine_session_id TEXT,
                unread_count INTEGER NOT NULL DEFAULT 0,
                last_seq INTEGER NOT NULL DEFAULT 0,
                engine_started INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                ts TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                UNIQUE(session_id, seq)
            );
            CREATE VIRTUAL TABLE events_fts USING fts5(
                session_id UNINDEXED, bot_id UNINDEXED, seq UNINDEXED, ts UNINDEXED, content
            );
            CREATE TABLE inbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                delivery_id TEXT NOT NULL UNIQUE,
                text TEXT NOT NULL,
                mode TEXT NOT NULL,
                attachments_json TEXT NOT NULL DEFAULT '[]',
                status TEXT NOT NULL DEFAULT 'pending',
                attempts INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE TABLE jobs (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                spec TEXT NOT NULL,
                prompt TEXT NOT NULL,
                target TEXT NOT NULL,
                active_hours TEXT,
                idle_only INTEGER NOT NULL DEFAULT 0,
                pre_check_cmd TEXT,
                quota_policy TEXT NOT NULL DEFAULT 'skip_when_high',
                enabled INTEGER NOT NULL DEFAULT 1,
                webhook_secret TEXT,
                next_run_at TEXT,
                last_run_at TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE postfach (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                read INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE TABLE user_core_proposals (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                proposed_text TEXT NOT NULL,
                reason TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                created_at TEXT NOT NULL
            );
            CREATE TABLE library_items (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(kind, name)
            );
            CREATE TABLE bot_library (
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                item_id TEXT NOT NULL REFERENCES library_items(id) ON DELETE CASCADE,
                assigned_at TEXT NOT NULL,
                PRIMARY KEY (bot_id, item_id)
            );
            CREATE TABLE hosts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                ws_url TEXT NOT NULL,
                tailscale_name TEXT,
                created_at TEXT NOT NULL
            );
            PRAGMA user_version = 3;
            ",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO bots (id, name, engine, model, auth_mode_json, workspace_path, persona, permissions, created_at)
             VALUES (?1, 'v3bot', 'claude_code', NULL, '{\"kind\":\"subscription\"}', '/tmp/v3bot', '', '\"bypassPermissions\"', ?2)",
            params![bot_id.to_string(), now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, bot_id, kind, engine_session_id, title, status, parent_id, worktree_path, fork_from_engine_session_id, unread_count, last_seq, engine_started, created_at, updated_at)
             VALUES (?1, ?2, 'main', ?3, 'Main', 'idle', NULL, NULL, NULL, 0, 0, 0, ?4, ?4)",
            params![main_id.to_string(), bot_id.to_string(), Uuid::new_v4().to_string(), now],
        )
        .unwrap();
    }

    let store = Store::open(tmp.path()).unwrap();

    let has_backup = has_pre_migration_backup(tmp.path());
    assert!(has_backup, "expected pre-migration backup for v3->v4");

    let version: i64 = store
        .lock_conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, migrations::CURRENT_SCHEMA_VERSION);

    // Rooms & room_messages CRUD
    let room = store.create_room("war-room", &[bot_id]).unwrap();
    assert_eq!(store.list_rooms().unwrap().len(), 1);
    let msg = store
        .add_room_message(room.id, "user", None, "Status update?")
        .unwrap();
    assert_eq!(msg.sender, "user");
    let reply = store
        .add_room_message(room.id, "v3bot", Some(bot_id), "All green.")
        .unwrap();
    assert_eq!(reply.sender_bot_id, Some(bot_id));
    assert_eq!(store.list_room_messages(room.id).unwrap().len(), 2);
    assert_eq!(
        store.recent_room_messages(room.id, 1).unwrap()[0].text,
        "All green."
    );
    store.delete_room(room.id).unwrap();
    assert!(store.list_rooms().unwrap().is_empty());

    // Checkpoints CRUD
    let cp = store
        .create_checkpoint(
            main_id,
            5,
            "abcdef123456",
            Some("stash123"),
            "Before refactor",
        )
        .unwrap();
    assert_eq!(
        store.get_checkpoint(cp.id).unwrap().git_head,
        "abcdef123456"
    );
    assert_eq!(store.list_checkpoints(main_id).unwrap().len(), 1);
    // Retention keeps the newest checkpoints and reports the dropped ids.
    let newer: Vec<_> = (6..9)
        .map(|seq| {
            store
                .create_checkpoint(main_id, seq, "abcdef123456", None, "later turn")
                .unwrap()
        })
        .collect();
    let pruned = store.prune_checkpoints(main_id, 2).unwrap();
    let kept: Vec<_> = store
        .list_checkpoints(main_id)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(kept, vec![newer[2].id, newer[1].id]);
    assert_eq!(pruned.len(), 2);
    assert!(pruned.contains(&cp.id) && pruned.contains(&newer[0].id));
    assert!(store.prune_checkpoints(main_id, 2).unwrap().is_empty());

    // Audit log CRUD + filtering
    store
        .record_audit(Some(bot_id), Some(main_id), "memory_write", "saved fact")
        .unwrap();
    store
        .record_audit(None, None, "rewind", "rewound session")
        .unwrap();
    assert_eq!(store.list_audit(None, None, 10).unwrap().len(), 2);
    assert_eq!(
        store
            .list_audit(Some(bot_id), Some("memory_write"), 10)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn migrate_v4_to_v5_adds_effort_column_preserves_backup_and_updates_effort() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("hespa.db");
    let bot_id = Uuid::new_v4();
    let main_id = Uuid::new_v4();
    let now = Utc::now().to_rfc3339();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE bots (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                engine TEXT NOT NULL,
                model TEXT,
                auth_mode_json TEXT NOT NULL,
                workspace_path TEXT NOT NULL,
                persona TEXT NOT NULL,
                permissions TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                engine_session_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                parent_id TEXT,
                worktree_path TEXT,
                fork_from_engine_session_id TEXT,
                unread_count INTEGER NOT NULL DEFAULT 0,
                last_seq INTEGER NOT NULL DEFAULT 0,
                engine_started INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                ts TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                UNIQUE(session_id, seq)
            );
            CREATE VIRTUAL TABLE events_fts USING fts5(
                session_id UNINDEXED, bot_id UNINDEXED, seq UNINDEXED, ts UNINDEXED, content
            );
            CREATE TABLE inbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                delivery_id TEXT NOT NULL UNIQUE,
                text TEXT NOT NULL,
                mode TEXT NOT NULL,
                attachments_json TEXT NOT NULL DEFAULT '[]',
                status TEXT NOT NULL DEFAULT 'pending',
                attempts INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE TABLE jobs (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                spec TEXT NOT NULL,
                prompt TEXT NOT NULL,
                target TEXT NOT NULL,
                active_hours TEXT,
                idle_only INTEGER NOT NULL DEFAULT 0,
                pre_check_cmd TEXT,
                quota_policy TEXT NOT NULL DEFAULT 'skip_when_high',
                enabled INTEGER NOT NULL DEFAULT 1,
                webhook_secret TEXT,
                next_run_at TEXT,
                last_run_at TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE postfach (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                read INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE TABLE user_core_proposals (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                proposed_text TEXT NOT NULL,
                reason TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                created_at TEXT NOT NULL
            );
            CREATE TABLE library_items (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(kind, name)
            );
            CREATE TABLE bot_library (
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                item_id TEXT NOT NULL REFERENCES library_items(id) ON DELETE CASCADE,
                assigned_at TEXT NOT NULL,
                PRIMARY KEY (bot_id, item_id)
            );
            CREATE TABLE hosts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                ws_url TEXT NOT NULL,
                tailscale_name TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE rooms (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                bot_ids_json TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE room_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
                sender TEXT NOT NULL,
                sender_bot_id TEXT,
                text TEXT NOT NULL,
                ts TEXT NOT NULL
            );
            CREATE TABLE checkpoints (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                git_head TEXT NOT NULL,
                stash_ref TEXT,
                label TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE audit_log (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts TEXT NOT NULL,
                bot_id TEXT,
                session_id TEXT,
                kind TEXT NOT NULL,
                summary TEXT NOT NULL
            );
            PRAGMA user_version = 4;
            ",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO bots (id, name, engine, model, auth_mode_json, workspace_path, persona, permissions, created_at)
             VALUES (?1, 'v4bot', 'claude_code', 'opus', '{\"kind\":\"subscription\"}', '/tmp/v4bot', '', '\"bypassPermissions\"', ?2)",
            params![bot_id.to_string(), now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, bot_id, kind, engine_session_id, title, status, parent_id, worktree_path, fork_from_engine_session_id, unread_count, last_seq, engine_started, created_at, updated_at)
             VALUES (?1, ?2, 'main', ?3, 'Main', 'idle', NULL, NULL, NULL, 0, 0, 0, ?4, ?4)",
            params![main_id.to_string(), bot_id.to_string(), Uuid::new_v4().to_string(), now],
        )
        .unwrap();
    }

    let store = Store::open(tmp.path()).unwrap();

    let has_backup = has_pre_migration_backup(tmp.path());
    assert!(has_backup, "expected pre-migration backup for v4->v5");

    let version: i64 = store
        .lock_conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, migrations::CURRENT_SCHEMA_VERSION);

    let migrated = store.get_bot(bot_id).unwrap();
    assert_eq!(migrated.name, "v4bot");
    assert_eq!(migrated.model.as_deref(), Some("opus"));
    assert_eq!(migrated.effort, ReasoningEffort::Default);

    // Updating effort persists cleanly across reads.
    let updated = store
        .update_bot(
            bot_id,
            &UpdateBotSpec {
                effort: Some(ReasoningEffort::Max),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(updated.effort, ReasoningEffort::Max);
    assert_eq!(
        store.get_bot_by_name("v4bot").unwrap().unwrap().effort,
        ReasoningEffort::Max
    );
}

#[test]
fn migrate_v5_to_v6_creates_backup_and_supports_v6_tables() {
    use hespa_proto::{
        DeliverableKind, GoalContract, GoalStatus, HookAction, HookConfig, HookEvent, KanbanStatus,
        KanbanWorkspaceMode, LoopStatus, SessionGoal, SessionLoop,
    };

    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("hespa.db");
    let bot_id = Uuid::new_v4();
    let main_id = Uuid::new_v4();
    let now = Utc::now().to_rfc3339();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE bots (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                engine TEXT NOT NULL,
                model TEXT,
                effort TEXT NOT NULL DEFAULT 'default',
                auth_mode_json TEXT NOT NULL,
                workspace_path TEXT NOT NULL,
                persona TEXT NOT NULL,
                permissions TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                engine_session_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                parent_id TEXT,
                worktree_path TEXT,
                fork_from_engine_session_id TEXT,
                unread_count INTEGER NOT NULL DEFAULT 0,
                last_seq INTEGER NOT NULL DEFAULT 0,
                engine_started INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                ts TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                UNIQUE(session_id, seq)
            );
            CREATE VIRTUAL TABLE events_fts USING fts5(
                session_id UNINDEXED, bot_id UNINDEXED, seq UNINDEXED, ts UNINDEXED, content
            );
            CREATE TABLE inbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                delivery_id TEXT NOT NULL UNIQUE,
                text TEXT NOT NULL,
                mode TEXT NOT NULL,
                attachments_json TEXT NOT NULL DEFAULT '[]',
                status TEXT NOT NULL DEFAULT 'pending',
                attempts INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE TABLE jobs (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                spec TEXT NOT NULL,
                prompt TEXT NOT NULL,
                target TEXT NOT NULL,
                active_hours TEXT,
                idle_only INTEGER NOT NULL DEFAULT 0,
                pre_check_cmd TEXT,
                quota_policy TEXT NOT NULL DEFAULT 'skip_when_high',
                enabled INTEGER NOT NULL DEFAULT 1,
                webhook_secret TEXT,
                next_run_at TEXT,
                last_run_at TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE postfach (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                read INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE TABLE user_core_proposals (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                proposed_text TEXT NOT NULL,
                reason TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                created_at TEXT NOT NULL
            );
            CREATE TABLE library_items (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(kind, name)
            );
            CREATE TABLE bot_library (
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                item_id TEXT NOT NULL REFERENCES library_items(id) ON DELETE CASCADE,
                assigned_at TEXT NOT NULL,
                PRIMARY KEY (bot_id, item_id)
            );
            CREATE TABLE hosts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                ws_url TEXT NOT NULL,
                tailscale_name TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE rooms (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                bot_ids_json TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE room_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
                sender TEXT NOT NULL,
                sender_bot_id TEXT,
                text TEXT NOT NULL,
                ts TEXT NOT NULL
            );
            CREATE TABLE checkpoints (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                git_head TEXT NOT NULL,
                stash_ref TEXT,
                label TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE audit_log (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts TEXT NOT NULL,
                bot_id TEXT,
                session_id TEXT,
                kind TEXT NOT NULL,
                summary TEXT NOT NULL
            );
            PRAGMA user_version = 5;
            ",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO bots (id, name, engine, model, effort, auth_mode_json, workspace_path, persona, permissions, created_at)
             VALUES (?1, 'v5bot', 'claude_code', 'opus', 'high', '{\"kind\":\"subscription\"}', '/tmp/v5bot', '', '\"bypassPermissions\"', ?2)",
            params![bot_id.to_string(), now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, bot_id, kind, engine_session_id, title, status, parent_id, worktree_path, fork_from_engine_session_id, unread_count, last_seq, engine_started, created_at, updated_at)
             VALUES (?1, ?2, 'main', ?3, 'Main', 'idle', NULL, NULL, NULL, 0, 0, 0, ?4, ?4)",
            params![main_id.to_string(), bot_id.to_string(), Uuid::new_v4().to_string(), now],
        )
        .unwrap();
    }

    let store = Store::open(tmp.path()).unwrap();
    let has_backup = has_pre_migration_backup(tmp.path());
    assert!(has_backup, "expected pre-migration backup for v5->v6");

    let version: i64 = store
        .lock_conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, migrations::CURRENT_SCHEMA_VERSION);

    // Goal CRUD
    let now_dt = Utc::now();
    let goal = SessionGoal {
        id: Uuid::new_v4(),
        session_id: main_id,
        objective: "Ship v0.4".to_owned(),
        contract: GoalContract::default(),
        subgoals: vec!["Add tests".to_owned()],
        quality_gates: vec!["true".to_owned()],
        staged_gates: Vec::new(),
        max_turns: 5,
        turns_used: 0,
        status: GoalStatus::Active,
        last_gate_summary: None,
        created_at: now_dt,
        updated_at: now_dt,
    };
    store.upsert_session_goal(&goal).unwrap();
    assert_eq!(store.list_active_goals().unwrap().len(), 1);

    // Loop CRUD
    let lp = SessionLoop {
        id: Uuid::new_v4(),
        session_id: main_id,
        prompt: "Check CI".to_owned(),
        interval_secs: None,
        current_delay_secs: 60,
        max_ticks: 10,
        ticks_fired: 0,
        next_run_at: now_dt,
        status: LoopStatus::Active,
        last_reply_hash: None,
        created_at: now_dt,
        updated_at: now_dt,
    };
    store.upsert_session_loop(&lp).unwrap();
    assert_eq!(store.list_active_loops().unwrap().len(), 1);

    // Kanban + dependencies + promotion + comments
    let parent = store
        .create_kanban_task(&super::CreateKanbanSpec {
            board: None,
            title: "Parent task".to_owned(),
            body: "First".to_owned(),
            assignee_bot_id: Some(bot_id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    let child = store
        .create_kanban_task(&super::CreateKanbanSpec {
            board: None,
            title: "Child task".to_owned(),
            body: "Depends on parent".to_owned(),
            assignee_bot_id: Some(bot_id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::Worktree,
            parent_ids: vec![parent.id],
            goal_mode: true,
            quality_gate_cmd: Some("cargo test".to_owned()),
            quality_gate_from_agent: false,
        })
        .unwrap();
    assert_eq!(store.count_open_kanban_tasks().unwrap(), 2);

    // Only parent should promote while parent is not Done.
    let promoted1 = store.promote_ready_kanban_tasks(None).unwrap();
    assert_eq!(promoted1.len(), 1);
    assert_eq!(promoted1[0].id, parent.id);
    assert_eq!(
        store.get_kanban_task(child.id).unwrap().status,
        KanbanStatus::Todo
    );

    // Completing parent unlocks child.
    store
        .update_kanban_task(
            parent.id,
            &super::UpdateKanbanPatch {
                status: Some(KanbanStatus::Done),
                ..Default::default()
            },
        )
        .unwrap();
    let promoted2 = store.promote_ready_kanban_tasks(None).unwrap();
    assert_eq!(promoted2.len(), 1);
    assert_eq!(promoted2[0].id, child.id);

    store
        .add_kanban_comment(child.id, "v5bot", "Starting work")
        .unwrap();
    assert_eq!(store.list_kanban_comments(child.id).unwrap().len(), 1);

    // Hooks + Deliverables
    let hook = store
        .upsert_hook(&HookConfig {
            id: "h1".to_owned(),
            name: "Notify".to_owned(),
            enabled: true,
            events: vec![HookEvent::GoalAchieved],
            action: HookAction::Shell {
                fail_open: false,
                command: "echo ok".to_owned(),
                timeout_secs: 5,
            },
        })
        .unwrap();
    assert_eq!(store.count_hooks().unwrap(), 1);
    assert_eq!(store.get_hook(&hook.id).unwrap().name, "Notify");

    let deliv = store
        .register_deliverable(
            Some(main_id),
            "/tmp/report.pdf",
            "report.pdf",
            DeliverableKind::Document,
            "application/pdf",
            1024,
        )
        .unwrap();
    assert_eq!(
        store.get_deliverable(&deliv.id).unwrap().filename,
        "report.pdf"
    );
}

#[test]
fn kanban_branch_lookup_requires_exact_worktree_leaf_and_supports_pr_url() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("repo");
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "branch-bot".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Test".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })
        .unwrap();

    let task = store
        .create_kanban_task(&CreateKanbanSpec {
            board: None,
            title: "Fix OAuth".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(bot.id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::Worktree,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    store
        .set_kanban_runtime_state(
            task.id,
            KanbanStatus::Running,
            Some(main.id),
            Some("/repos/app/.hespa-worktrees/fix-oauth-deadbeef"),
            &[],
            0,
            None,
        )
        .unwrap();
    store
        .set_kanban_pr_url(task.id, "https://github.com/acme/app/pull/42")
        .unwrap();

    // Substring slugs MUST NOT match!
    assert!(store.find_kanban_task_by_branch("fix").unwrap().is_none());
    assert!(
        store
            .find_kanban_task_by_branch("hespa/fix-oauth")
            .unwrap()
            .is_none()
    );
    assert!(store.find_kanban_task_by_branch("app").unwrap().is_none());

    // Exact worktree leaf / hespa/<leaf> matches cleanly.
    assert_eq!(
        store
            .find_kanban_task_by_branch("hespa/fix-oauth-deadbeef")
            .unwrap()
            .map(|t| t.id),
        Some(task.id)
    );
    assert_eq!(
        store
            .find_kanban_task_by_pr_url("https://github.com/acme/app/pull/42/")
            .unwrap()
            .map(|t| t.id),
        Some(task.id)
    );
    assert!(
        store
            .find_kanban_task_by_pr_url("https://github.com/acme/app/pull/420")
            .unwrap()
            .is_none()
    );
}

#[test]
fn v9_schema_online_backup_sandbox_auth_pairing_scratch_contracts_and_curation() {
    use chrono::Duration;
    use hespa_proto::{ChannelKind, SandboxMode};

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();

    let version: i64 = store
        .lock_conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, migrations::CURRENT_SCHEMA_VERSION);

    let ws = tmp.path().join("bot-v9");
    let (bot, _) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "sandboxed".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Engineer".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // 1. Bot sandbox persistence
    let sb = store
        .set_bot_sandbox(bot.id, SandboxMode::Docker, Some("ubuntu:24.04"), true)
        .unwrap();
    assert_eq!(sb.mode, SandboxMode::Docker);
    assert_eq!(sb.image.as_deref(), Some("ubuntu:24.04"));
    assert!(sb.network_none);
    assert_eq!(store.get_bot_sandbox(bot.id).unwrap(), sb);
    assert_eq!(store.list_bot_sandboxes().unwrap().len(), 1);

    // 2. Host auth token env persistence
    let host = store
        .add_host("mac-studio", "ws://100.64.0.10:7420/ws", Some("mac-studio"))
        .unwrap();
    assert_eq!(
        store
            .set_host_auth(host.id, Some("MAC_STUDIO_TOKEN"))
            .unwrap()
            .as_deref(),
        Some("MAC_STUDIO_TOKEN")
    );
    assert_eq!(
        store.get_host_auth_env(host.id).unwrap().as_deref(),
        Some("MAC_STUDIO_TOKEN")
    );
    assert!(store.set_host_auth(host.id, Some("BAD-ENV NAME")).is_err());
    // The host list carries the variable name, so clients show it after a restart.
    assert_eq!(
        store.list_hosts().unwrap()[0].auth_token_env.as_deref(),
        Some("MAC_STUDIO_TOKEN")
    );

    // 3. Job scratchpad + 64 KiB cap
    let job = store
        .create_job(&CreateJobSpec {
            bot_id: bot.id,
            name: "nightly-check".to_owned(),
            kind: JobKind::Every,
            spec: "3600".to_owned(),
            prompt: "Check CI".to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: QuotaPolicy::SkipWhenHigh,
            action: hespa_proto::JobAction::default(),
            delivery: hespa_proto::JobDelivery::default(),
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
        .unwrap();
    assert_eq!(store.get_job_scratch(job.id).unwrap(), "");
    store.update_job_scratch(job.id, "cursor=1042").unwrap();
    assert_eq!(store.get_job_scratch(job.id).unwrap(), "cursor=1042");
    let oversized = "x".repeat(super::JOB_SCRATCH_MAX_BYTES + 1);
    assert!(store.update_job_scratch(job.id, &oversized).is_err());

    // 4. Kanban CI completion contract + OWNER/REPO validation
    let task = store
        .create_kanban_task(&CreateKanbanSpec {
            board: None,
            title: "Ship v0.4".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(bot.id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::Worktree,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    assert!(
        store
            .set_kanban_contract(task.id, Some("bad repo"))
            .is_err()
    );
    assert_eq!(
        store
            .set_kanban_contract(task.id, Some("hespa-dev/hespa"))
            .unwrap()
            .as_deref(),
        Some("hespa-dev/hespa")
    );
    assert_eq!(
        store.list_kanban_contracts().unwrap(),
        vec![(task.id, "hespa-dev/hespa".to_owned())]
    );

    // 5. Channel DM pairing codes: 8-char unambiguous alphabet, TTL auto-purge, rate limit
    let now = Utc::now();
    let p1 = store
        .create_pairing_code(ChannelKind::Telegram, "4242", "Alice", now)
        .unwrap();
    assert_eq!(p1.code.len(), 8);
    assert!(
        !p1.code
            .chars()
            .any(|c| matches!(c, '0' | 'O' | '1' | 'I' | 'L'))
    );
    let _p2 = store
        .create_pairing_code(ChannelKind::Telegram, "4242", "Alice", now)
        .unwrap();
    let _p3 = store
        .create_pairing_code(ChannelKind::Telegram, "4242", "Alice", now)
        .unwrap();
    // 4th active code within TTL hits rate limit.
    assert!(matches!(
        store.create_pairing_code(ChannelKind::Telegram, "4242", "Alice", now),
        Err(DbError::RateLimited(_))
    ));
    // Resolving consumes code (case-insensitive).
    let resolved = store
        .resolve_pairing_code(&p1.code.to_ascii_lowercase(), now)
        .unwrap();
    assert_eq!(resolved.external_id, "4242");
    assert!(store.resolve_pairing_code(&p1.code, now).is_err());
    // Auto-purge after 2h leaves 0 active codes.
    assert!(
        store
            .list_pairing_codes(now + Duration::hours(2))
            .unwrap()
            .is_empty()
    );

    // 6. Library item metadata + stale skill curation (>30d)
    let stale_item = store
        .create_library_item(&CreateLibraryItemSpec {
            kind: LibraryItemKind::Skill,
            name: "old-skill".to_owned(),
            description: "Old".to_owned(),
            content: "# Old".to_owned(),
        })
        .unwrap();
    let pinned_item = store
        .create_library_item(&CreateLibraryItemSpec {
            kind: LibraryItemKind::Skill,
            name: "pinned-skill".to_owned(),
            description: "Pinned".to_owned(),
            content: "# Pinned".to_owned(),
        })
        .unwrap();
    store
        .curate_library_item(pinned_item.id, Some(true), Some(false))
        .unwrap();
    let archived = store
        .curate_stale_skills(now + Duration::days(35), 30)
        .unwrap();
    assert_eq!(archived, vec![stale_item.id]);
    assert!(
        store
            .get_library_item_meta(stale_item.id)
            .unwrap()
            .unwrap()
            .archived
    );
    assert!(
        !store
            .get_library_item_meta(pinned_item.id)
            .unwrap()
            .unwrap()
            .archived
    );

    // 7. Atomic SQLite online backup via VACUUM INTO (including overwrite!)
    let backup_path = tmp.path().join("backups").join("hespa-snapshot.db");
    store.backup_to(&backup_path).unwrap();
    assert!(backup_path.is_file());
    // Second backup to the same path must overwrite cleanly.
    store.backup_to(&backup_path).unwrap();
    let backup_conn = Connection::open(&backup_path).unwrap();
    let bot_count: i64 = backup_conn
        .query_row("SELECT COUNT(*) FROM bots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bot_count, 1);
}

#[test]
fn v11_migration_is_idempotent_and_supports_job_updates_and_run_pruning() {
    use chrono::Duration;
    use hespa_proto::{JobAction, JobDelivery, JobRun, JobRunOutcome, UpdateJobSpec};

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("ws-v11");
    let (bot, _) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "routine-bot".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Routines".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // Create a routine with custom action, delivery, and timezone flag.
    let backup_dir = tmp.path().join("custom-backups");
    let job = store
        .create_job(&CreateJobSpec {
            bot_id: bot.id,
            name: "nightly-backup".to_owned(),
            kind: JobKind::Cron,
            spec: "0 3 * * *".to_owned(),
            prompt: String::new(),
            target: JobTarget::Thread,
            active_hours: Some("01:00-05:00".to_owned()),
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: QuotaPolicy::Run,
            action: JobAction::Backup {
                dest_dir: Some(backup_dir.to_string_lossy().into_owned()),
                keep_last: Some(5),
            },
            delivery: JobDelivery::Silent,
            use_local_tz: false,
            timezone: None,
            deliver_to: Vec::new(),
        })
        .unwrap();

    let loaded = store.get_job(job.id).unwrap();
    assert_eq!(
        loaded.action,
        JobAction::Backup {
            dest_dir: Some(backup_dir.to_string_lossy().into_owned()),
            keep_last: Some(5),
        }
    );
    assert_eq!(loaded.delivery, JobDelivery::Silent);
    assert!(!loaded.use_local_tz);

    // Update job in place (including clearing active_hours & changing action/delivery/use_local_tz).
    let updated_next = Utc::now() + Duration::hours(2);
    let updated = store
        .update_job(
            job.id,
            &UpdateJobSpec {
                name: Some("daily-evolve".to_owned()),
                kind: Some(JobKind::Every),
                spec: Some("7200".to_owned()),
                active_hours: Some(None),
                idle_only: Some(true),
                pre_check_cmd: Some(Some("true".to_owned())),
                action: Some(JobAction::EvolveLayerA),
                delivery: Some(JobDelivery::ChannelPush),
                use_local_tz: Some(true),
                enabled: Some(false),
                ..Default::default()
            },
            Some(updated_next),
        )
        .unwrap();
    assert_eq!(updated.name, "daily-evolve");
    assert_eq!(updated.kind, JobKind::Every);
    assert_eq!(updated.spec, "7200");
    assert_eq!(updated.active_hours, None);
    assert!(updated.idle_only);
    assert_eq!(updated.pre_check_cmd.as_deref(), Some("true"));
    assert_eq!(updated.action, JobAction::EvolveLayerA);
    assert_eq!(updated.delivery, JobDelivery::ChannelPush);
    assert!(updated.use_local_tz);
    assert!(!updated.enabled);
    assert_eq!(updated.next_run_at, Some(updated_next));

    // Insert + finish a job run.
    let run_id = Uuid::new_v4();
    let t0 = Utc::now();
    store
        .insert_job_run(&JobRun {
            id: run_id,
            job_id: job.id,
            bot_id: bot.id,
            trigger: "manual".to_owned(),
            outcome: JobRunOutcome::Running,
            session_id: None,
            summary: String::new(),
            started_at: t0,
            finished_at: None,
            duration_ms: None,
        })
        .unwrap();
    let finished = store
        .finish_job_run(
            run_id,
            JobRunOutcome::Succeeded,
            None,
            "Mined 2 episodes, proposed 1 candidate(s)",
            42,
        )
        .unwrap();
    assert_eq!(finished.outcome, JobRunOutcome::Succeeded);
    assert_eq!(
        finished.summary,
        "Mined 2 episodes, proposed 1 candidate(s)"
    );
    assert_eq!(finished.duration_ms, Some(42));
    assert!(finished.finished_at.is_some());

    // Insert 105 more runs -> auto-pruning must retain exactly the newest 100 per job.
    for i in 1..=105i64 {
        let ts = t0 + Duration::seconds(i);
        store
            .insert_job_run(&JobRun {
                id: Uuid::new_v4(),
                job_id: job.id,
                bot_id: bot.id,
                trigger: "schedule".to_owned(),
                outcome: JobRunOutcome::NothingToDo,
                session_id: None,
                summary: format!("run-{i}"),
                started_at: ts,
                finished_at: Some(ts),
                duration_ms: Some(1),
            })
            .unwrap();
    }
    let all_runs = store.list_job_runs(Some(job.id), 200).unwrap();
    assert_eq!(all_runs.len(), 100);
    assert_eq!(all_runs[0].summary, "run-105");
    assert_eq!(all_runs[99].summary, "run-6");

    // Re-run v11 migration against an already-migrated DB (idempotency check via PRAGMA table_info).
    drop(store);
    {
        let raw = Connection::open(tmp.path().join("hespa.db")).unwrap();
        raw.execute_batch("PRAGMA user_version = 10;").unwrap();
    }
    let reopened = Store::reopen_after_drop(tmp.path()).unwrap();
    let version: i64 = reopened
        .lock_conn()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, migrations::CURRENT_SCHEMA_VERSION);
    assert_eq!(reopened.get_job(job.id).unwrap().name, "daily-evolve");
    assert_eq!(
        reopened.list_job_runs(Some(job.id), 200).unwrap().len(),
        100
    );
}

#[test]
fn recover_interrupted_on_boot_fails_running_inbox_and_blocks_orphaned_kanban() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("crash-bot");
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "crashbot".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Resilient engineer".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // Enqueue two inbox rows: claim the first (simulating mid-turn 'running') and leave
    // the second as truly queued 'pending'.
    let running_item = store
        .enqueue_inbox(
            main.id,
            Uuid::new_v4(),
            "mid-turn crashed prompt",
            InboxMode::Queue,
            &[],
        )
        .unwrap()
        .unwrap();
    let pending_item = store
        .enqueue_inbox(
            main.id,
            Uuid::new_v4(),
            "queued follow-up",
            InboxMode::Queue,
            &[],
        )
        .unwrap()
        .unwrap();
    let claimed = store.claim_next_inbox(main.id).unwrap().unwrap();
    assert_eq!(claimed.id, running_item.id);
    store
        .update_session_status(main.id, hespa_proto::SessionStatus::Running)
        .unwrap();

    // Create two Kanban tasks: one orphaned in 'running', one already 'done'.
    let running_task = store
        .create_kanban_task(&CreateKanbanSpec {
            board: Some("default".to_owned()),
            title: "Orphaned task".to_owned(),
            body: "Was mid-flight".to_owned(),
            assignee_bot_id: Some(bot.id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    store
        .set_kanban_runtime_state(
            running_task.id,
            KanbanStatus::Running,
            Some(main.id),
            None,
            &[],
            0,
            None,
        )
        .unwrap();

    let done_task = store
        .create_kanban_task(&CreateKanbanSpec {
            board: Some("default".to_owned()),
            title: "Completed task".to_owned(),
            body: "Already finished".to_owned(),
            assignee_bot_id: Some(bot.id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    store
        .set_kanban_runtime_state(done_task.id, KanbanStatus::Done, None, None, &[], 0, None)
        .unwrap();

    // Simulate restart by reopening the store and running boot recovery.
    drop(store);
    let reopened = Store::reopen_after_drop(tmp.path()).unwrap();
    let (interrupted, running_kanban) = reopened.recover_interrupted_on_boot().unwrap();

    assert_eq!(interrupted, vec![(main.id, bot.id)]);
    // Running tasks are reported, not touched: the manager resumes or blocks them.
    assert_eq!(running_kanban, vec![running_task.id]);
    assert_eq!(
        reopened.get_kanban_task(running_task.id).unwrap().status,
        KanbanStatus::Running
    );
    assert_eq!(
        reopened
            .block_kanban_after_restart(&running_kanban, "Daemon restarted")
            .unwrap(),
        1
    );

    // Session status reset to idle.
    assert_eq!(
        reopened.get_session(main.id).unwrap().status,
        hespa_proto::SessionStatus::Idle
    );

    // Crashed 'running' inbox row is now 'failed', while queued 'pending' row stays 'pending'.
    let running_status: String = reopened
        .lock_conn()
        .query_row(
            "SELECT status FROM inbox WHERE id = ?1",
            params![running_item.id],
            |r| r.get(0),
        )
        .unwrap();
    let pending_status: String = reopened
        .lock_conn()
        .query_row(
            "SELECT status FROM inbox WHERE id = ?1",
            params![pending_item.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(running_status, "failed");
    assert_eq!(pending_status, "pending");
    assert_eq!(
        reopened.list_sessions_with_pending_inbox().unwrap(),
        vec![main.id]
    );

    // Orphaned 'running' Kanban task became 'blocked' with explanatory last_error; 'done' untouched.
    let recovered_task = reopened.get_kanban_task(running_task.id).unwrap();
    assert_eq!(recovered_task.status, KanbanStatus::Blocked);
    assert_eq!(
        recovered_task.last_error.as_deref(),
        Some("Daemon restarted")
    );
    assert_eq!(
        reopened.get_kanban_task(done_task.id).unwrap().status,
        KanbanStatus::Done
    );
}

#[test]
fn session_lifecycle_rename_pin_archive_delete_and_smart_sorting() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("organizer");
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "organizer".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    let t_plain = store.create_thread(bot.id, "plain-thread").unwrap();
    let t_pinned = store.create_thread(bot.id, "pinned-thread").unwrap();
    let t_running = store.create_thread(bot.id, "running-thread").unwrap();
    let t_unread = store.create_thread(bot.id, "unread-thread").unwrap();
    let t_archived = store.create_thread(bot.id, "archived-thread").unwrap();

    // Rename works and trims whitespace.
    let renamed = store
        .rename_session(t_plain.id, "  renamed-chat  ")
        .unwrap();
    assert_eq!(renamed.title, "renamed-chat");

    // Pin, Running, Unread, and Archive state transitions.
    let pinned = store.set_session_pinned(t_pinned.id, true).unwrap();
    assert!(pinned.pinned);

    store
        .update_session_status(t_running.id, hespa_proto::SessionStatus::Running)
        .unwrap();
    store.increment_unread(t_unread.id).unwrap();

    // Archiving a thread clears pinned and moves it after active threads.
    store.set_session_pinned(t_archived.id, true).unwrap();
    let archived = store.set_session_archived(t_archived.id, true).unwrap();
    assert!(archived.archived);
    assert!(!archived.pinned);

    // Main session is protected against archiving and deletion.
    assert!(store.set_session_archived(main.id, true).is_err());
    assert!(store.delete_session(main.id).is_err());

    // Smart deterministic ordering:
    // Main -> Pinned -> Running -> Unread -> Plain -> Archived
    let ordered: Vec<Uuid> = store
        .list_sessions(bot.id)
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(
        ordered,
        vec![
            main.id,
            t_pinned.id,
            t_running.id,
            t_unread.id,
            t_plain.id,
            t_archived.id
        ]
    );

    // Deleting a non-main thread removes it permanently.
    let (deleted_bot, deleted_id) = store.delete_session(t_archived.id).unwrap();
    assert_eq!(deleted_bot, bot.id);
    assert_eq!(deleted_id, t_archived.id);
    assert!(store.get_session(t_archived.id).is_err());
}

#[test]
fn unknown_sandbox_mode_fails_closed_instead_of_degrading_to_off() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("boxed");
    let (bot, _main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "boxed".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    store
        .set_bot_sandbox(bot.id, hespa_proto::SandboxMode::Docker, None, true)
        .unwrap();
    assert_eq!(
        store.get_bot_sandbox(bot.id).unwrap().mode,
        hespa_proto::SandboxMode::Docker
    );

    // A corrupted / future mode string must surface an error, never `Off`.
    store
        .lock_conn()
        .execute(
            "UPDATE bots SET sandbox_mode = 'gvisor' WHERE id = ?1",
            params![bot.id.to_string()],
        )
        .unwrap();
    assert!(store.get_bot_sandbox(bot.id).is_err());
}

#[test]
fn inbox_attended_flag_is_durable_and_defaults_to_unattended() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (_, main) = store
        .create_bot(&hespa_proto::CreateBotSpec {
            acp: None,
            name: "attend".to_owned(),
            engine: hespa_proto::EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: hespa_proto::ReasoningEffort::Default,
            auth_mode: hespa_proto::AuthMode::Subscription,
            permissions: hespa_proto::PermissionMode::Manual,
        })
        .unwrap();
    let human = Uuid::new_v4();
    let job = Uuid::new_v4();
    store
        .enqueue_inbox(
            main.id,
            human,
            "from a person",
            hespa_proto::InboxMode::Queue,
            &[],
        )
        .unwrap();
    store
        .enqueue_inbox(
            main.id,
            job,
            "from a job",
            hespa_proto::InboxMode::Queue,
            &[],
        )
        .unwrap();
    store.mark_inbox_attended(human).unwrap();
    drop(store);

    // Survives reopening (daemon restart).
    let store = Store::reopen_after_drop(tmp.path()).unwrap();
    let first = store.claim_next_inbox(main.id).unwrap().unwrap();
    assert_eq!(first.delivery_id, human);
    assert!(store.is_inbox_attended(first.id).unwrap());
    store.complete_inbox(first.id, true).unwrap();
    let second = store.claim_next_inbox(main.id).unwrap().unwrap();
    assert_eq!(second.delivery_id, job);
    assert!(!store.is_inbox_attended(second.id).unwrap());
}

#[test]
fn acp_bot_config_persists_validates_and_updates() {
    use hespa_proto::AcpAgentConfig;

    assert_eq!(persona_filename(EngineKind::Acp), "AGENTS.md");
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let spec = |name: &str, acp: Option<AcpAgentConfig>| CreateBotSpec {
        acp,
        name: name.to_owned(),
        engine: EngineKind::Acp,
        workspace_path: tmp.path().join(name).to_string_lossy().into_owned(),
        persona: String::new(),
        model: None,
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions: PermissionMode::Manual,
    };

    // An ACP bot without an agent is rejected up front.
    let err = store.create_bot(&spec("no-agent", None)).unwrap_err();
    assert!(matches!(err, DbError::InvalidInput(_)), "{err}");

    let mut cfg = AcpAgentConfig::from_preset("opencode");
    cfg.env
        .insert("OPENCODE_LOG".to_owned(), "debug".to_owned());
    let (bot, _) = store
        .create_bot(&spec("acp-bot", Some(cfg.clone())))
        .unwrap();
    assert_eq!(bot.acp.as_ref(), Some(&cfg));
    assert!(tmp.path().join("acp-bot").join("AGENTS.md").exists());

    // Round-trips through SQLite (fresh read, also after reopening the store).
    assert_eq!(store.get_bot(bot.id).unwrap().acp, Some(cfg));
    drop(store);
    let store = Store::reopen_after_drop(tmp.path()).unwrap();
    let custom = AcpAgentConfig::from_command("my-agent", vec!["--acp".to_owned()]);
    let updated = store
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                acp: Some(custom.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(updated.acp.as_ref(), Some(&custom));
    assert_eq!(store.get_bot(bot.id).unwrap().acp, Some(custom));

    // Clearing the agent of an ACP bot is refused; non-ACP bots ignore the column.
    let err = store
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                acp: Some(AcpAgentConfig::default()),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(matches!(err, DbError::InvalidInput(_)), "{err}");
    let switched = store
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                engine: Some(EngineKind::Codex),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(switched.engine, EngineKind::Codex);
}

fn seed_bot(
    store: &Store,
    ws: &std::path::Path,
    name: &str,
    engine: EngineKind,
) -> hespa_proto::Bot {
    store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: name.to_owned(),
            engine,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Helpful reviewer.".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap()
        .0
}

/// Snapshot of the persona file every engine gets: identical content, engine-native
/// filename, `shared/USER.md` inlined as a managed block instead of an `@` import.
#[test]
fn seeded_persona_files_snapshot_for_every_engine() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    fs::write(
        store.shared_user_md_path(),
        "# User Core\n\n- Prefers short answers\n",
    )
    .unwrap();
    let expected = "# {name}\n\n<!-- hespa:persona -->\nHelpful reviewer.\n<!-- /hespa:persona -->\n\n<!-- hespa:user-core -->\n# User Core\n\n- Prefers short answers\n<!-- /hespa:user-core -->\n";
    for (engine, file) in [
        (EngineKind::ClaudeCode, "CLAUDE.md"),
        (EngineKind::Codex, "AGENTS.md"),
        (EngineKind::Gemini, "GEMINI.md"),
        (EngineKind::Antigravity, "AGENTS.md"),
    ] {
        let name = format!("snap-{}", engine.as_str());
        let ws = tmp.path().join(&name);
        seed_bot(&store, &ws, &name, engine);
        assert_eq!(
            fs::read_to_string(ws.join(file)).unwrap(),
            expected.replace("{name}", &name),
            "{engine:?}"
        );
        let others: Vec<_> = ["CLAUDE.md", "AGENTS.md", "GEMINI.md"]
            .into_iter()
            .filter(|f| *f != file && ws.join(f).exists())
            .collect();
        assert!(
            others.is_empty(),
            "{engine:?} seeded extra files {others:?}"
        );
    }
}

fn git(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
}

/// Inside a git work tree the profile never reaches a committable file: it goes to the
/// git-excluded `.hespa/user-core.md` and persona files only reference it.
#[test]
fn git_workspaces_keep_the_user_profile_out_of_committable_files() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(&tmp.path().join("data")).unwrap();
    fs::write(
        store.shared_user_md_path(),
        "- Secret preference SECRET-1234\n",
    )
    .unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    assert!(git(&repo, &["init", "-q"]).status.success());

    let cases = [
        (EngineKind::ClaudeCode, "CLAUDE.md", "@.hespa/user-core.md"),
        (EngineKind::Gemini, "GEMINI.md", "@.hespa/user-core.md"),
        (
            EngineKind::Antigravity,
            "AGENTS.md",
            "@[USER.md](.hespa/user-core.md)",
        ),
        (
            EngineKind::Codex,
            "AGENTS.md",
            "@[USER.md](.hespa/user-core.md)",
        ),
    ];
    for (engine, file, reference) in cases {
        let name = format!("git-{}", engine.as_str());
        // The bot workspace is a sub-directory of the repository.
        let ws = repo.join(&name);
        seed_bot(&store, &ws, &name, engine);
        let persona = fs::read_to_string(ws.join(file)).unwrap();
        assert_eq!(
            persona,
            format!(
                "# {name}\n\n<!-- hespa:persona -->\nHelpful reviewer.\n<!-- /hespa:persona -->\n\n<!-- hespa:user-core -->\n{reference}\n<!-- /hespa:user-core -->\n"
            ),
            "{engine:?}"
        );
        assert_eq!(
            fs::read_to_string(ws.join(".hespa/user-core.md")).unwrap(),
            "- Secret preference SECRET-1234\n"
        );
        let ignored = git(
            &repo,
            &["check-ignore", "-q", &format!("{name}/.hespa/user-core.md")],
        );
        assert!(
            ignored.status.success(),
            "{engine:?}: profile copy is not ignored"
        );
    }
    // Excluded locally (once), never via .gitignore.
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches("**/.hespa/user-core.md").count(), 1);
    assert!(!repo.join(".gitignore").exists());
    // Nothing committable carries the profile.
    let status = git(&repo, &["status", "--porcelain", "--untracked-files=all"]);
    let listed = String::from_utf8_lossy(&status.stdout).into_owned();
    assert!(!listed.contains("user-core.md"), "{listed}");
    for line in listed.lines() {
        let path = repo.join(line[3..].trim());
        if path.is_file() {
            assert!(
                !fs::read_to_string(&path)
                    .unwrap_or_default()
                    .contains("SECRET-1234"),
                "{} contains the profile",
                path.display()
            );
        }
    }

    // Codex and generic ACP agents cannot import: they get it in the harness note.
    let codex_ws = repo.join("git-codex");
    assert_eq!(
        store
            .user_core_for_harness_note(EngineKind::Codex, &codex_ws)
            .as_deref(),
        Some("- Secret preference SECRET-1234")
    );
    assert!(
        store
            .user_core_for_harness_note(EngineKind::ClaudeCode, &repo.join("git-claude"))
            .is_none()
    );
    assert!(
        store
            .user_core_for_harness_note(EngineKind::Codex, &tmp.path().join("plain"))
            .is_none()
    );

    // A legacy line in a tracked persona file migrates to the reference, and a file the
    // user wrote without the line or block is never touched (and no copy is written).
    let legacy_ws = repo.join("legacy");
    let bot = seed_bot(&store, &legacy_ws, "legacy", EngineKind::ClaudeCode);
    fs::write(
        legacy_ws.join("CLAUDE.md"),
        format!("# mine\n\n@{}\n", store.shared_user_md_path().display()),
    )
    .unwrap();
    fs::remove_file(legacy_ws.join(".hespa/user-core.md")).unwrap();
    assert_eq!(store.sync_bot_user_core(&bot).unwrap(), 1);
    assert_eq!(
        fs::read_to_string(legacy_ws.join("CLAUDE.md")).unwrap(),
        "# mine\n\n<!-- hespa:user-core -->\n@.hespa/user-core.md\n<!-- /hespa:user-core -->\n"
    );
    assert!(legacy_ws.join(".hespa/user-core.md").is_file());

    let own_ws = repo.join("own");
    fs::create_dir_all(&own_ws).unwrap();
    fs::write(own_ws.join("CLAUDE.md"), "# my own instructions\n").unwrap();
    assert_eq!(store.sync_workspace_user_core(&own_ws).unwrap(), 0);
    assert_eq!(
        fs::read_to_string(own_ws.join("CLAUDE.md")).unwrap(),
        "# my own instructions\n"
    );
    assert!(!own_ws.join(".hespa").exists());

    // An inline block left over from a plain workspace turns into the reference once the
    // workspace is a git work tree.
    let plain = tmp.path().join("plain-then-git");
    let bot = seed_bot(&store, &plain, "plain-then-git", EngineKind::ClaudeCode);
    assert!(
        fs::read_to_string(plain.join("CLAUDE.md"))
            .unwrap()
            .contains("SECRET-1234")
    );
    assert!(git(&plain, &["init", "-q"]).status.success());
    assert_eq!(store.sync_bot_user_core(&bot).unwrap(), 1);
    assert!(
        !fs::read_to_string(plain.join("CLAUDE.md"))
            .unwrap()
            .contains("SECRET-1234")
    );
    assert!(
        git(&plain, &["check-ignore", "-q", ".hespa/user-core.md"])
            .status
            .success()
    );
}

#[test]
fn linked_worktrees_use_the_shared_exclude_file() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    assert!(git(&repo, &["init", "-q"]).status.success());
    assert!(
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init"
            ]
        )
        .status
        .success()
    );
    let wt = tmp.path().join("wt");
    assert!(
        git(&repo, &["worktree", "add", "-q", wt.to_str().unwrap()])
            .status
            .success()
    );
    let store = Store::open(&tmp.path().join("data")).unwrap();
    fs::write(store.shared_user_md_path(), "- profile\n").unwrap();
    fs::write(
        wt.join("CLAUDE.md"),
        "<!-- hespa:user-core -->\n<!-- /hespa:user-core -->\n",
    )
    .unwrap();
    assert_eq!(store.sync_workspace_user_core(&wt).unwrap(), 1);
    assert!(
        git(&wt, &["check-ignore", "-q", ".hespa/user-core.md"])
            .status
            .success()
    );
    assert!(
        fs::read_to_string(repo.join(".git/info/exclude"))
            .unwrap()
            .contains("**/.hespa/user-core.md")
    );
}

#[test]
fn legacy_user_md_import_is_migrated_and_refreshed_without_touching_hand_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    fs::write(store.shared_user_md_path(), "- v1\n").unwrap();
    let ws = tmp.path().join("legacy");
    let bot = seed_bot(&store, &ws, "legacy", EngineKind::ClaudeCode);
    let legacy_line = format!("@{}", store.shared_user_md_path().display());

    // A pre-upgrade CLAUDE.md with hand edits around the legacy import line.
    let legacy = format!(
        "# legacy\n\nMy rules.\n\n{legacy_line}\n\n<!-- hespa:evo:abcd1234 -->\n### Rule\nx\n<!-- /hespa:evo:abcd1234 -->\n"
    );
    fs::write(ws.join("CLAUDE.md"), &legacy).unwrap();
    // An unrelated hand-written AGENTS.md (no import) must never be modified.
    fs::write(ws.join("AGENTS.md"), "# mine\n").unwrap();

    assert_eq!(store.sync_bot_user_core(&bot).unwrap(), 1);
    let migrated = fs::read_to_string(ws.join("CLAUDE.md")).unwrap();
    assert_eq!(
        migrated,
        legacy.replace(
            &legacy_line,
            "<!-- hespa:user-core -->\n- v1\n<!-- /hespa:user-core -->"
        )
    );
    assert_eq!(
        fs::read_to_string(ws.join("AGENTS.md")).unwrap(),
        "# mine\n"
    );
    // Idempotent: nothing to write the second time.
    assert_eq!(store.sync_bot_user_core(&bot).unwrap(), 0);

    // A changed USER.md refreshes only the block.
    fs::write(store.shared_user_md_path(), "- v2\n").unwrap();
    let failures = store.sync_all_bots_user_core().unwrap();
    assert!(failures.is_empty());
    assert_eq!(
        fs::read_to_string(ws.join("CLAUDE.md")).unwrap(),
        migrated.replace("- v1", "- v2")
    );
}

#[test]
fn default_persona_with_legacy_import_still_follows_persona_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("old");
    let bot = seed_bot(&store, &ws, "old", EngineKind::Codex);
    // The default file as written by older versions.
    let legacy_default = format!(
        "# old\n\nHelpful reviewer.\n\n@{}\n",
        store.shared_user_md_path().display()
    );
    fs::write(ws.join("AGENTS.md"), &legacy_default).unwrap();
    store
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                persona: Some("Strict reviewer.".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    let updated = fs::read_to_string(ws.join("AGENTS.md")).unwrap();
    assert!(updated.starts_with(
        "# old\n\n<!-- hespa:persona -->\nStrict reviewer.\n<!-- /hespa:persona -->\n\n<!-- hespa:user-core -->\n"
    ));
    assert!(!updated.contains('@'));
}

#[test]
fn approved_user_core_proposal_is_appended_and_store_sync_refreshes_bots() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("p");
    let bot = seed_bot(&store, &ws, "p", EngineKind::Gemini);
    let p = store
        .create_proposal(bot.id, None, "- Works in UTC", "observed")
        .unwrap();
    store.resolve_proposal(p.id, true).unwrap();
    store.sync_all_bots_user_core().unwrap();
    let gemini = fs::read_to_string(ws.join("GEMINI.md")).unwrap();
    assert!(gemini.contains("- Works in UTC\n<!-- /hespa:user-core -->"));
    assert!(gemini.len() < USER_CORE_MAX_BYTES + 512);
}

#[test]
fn fork_at_message_copies_history_up_to_seq_and_keeps_context_until_cleared() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("bot-fork-at");
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "forkat".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Engineer".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    for text in ["first question", "first answer zebra", "second question"] {
        store
            .append_event(
                main.id,
                bot.id,
                EventPayload::AssistantText {
                    text: text.to_owned(),
                    thinking_duration_ms: None,
                },
            )
            .unwrap();
    }

    let fork = store
        .create_forked_session_at(main.id, "", 2, "[Context] earlier conversation")
        .unwrap();
    assert_eq!(fork.parent_id, Some(main.id));
    assert_eq!(fork.last_seq, 2);
    assert!(fork.title.ends_with("at #2"), "{}", fork.title);
    let (events, _) = store.events_after(fork.id, 0, 100).unwrap();
    assert_eq!(events.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2]);
    // History search finds the copied messages in the fork too.
    let hits = store.search_history("zebra", Some(bot.id), 10).unwrap();
    assert!(hits.iter().any(|h| h.session_id == fork.id));
    // The fork is a fresh engine conversation (no native resume of the parent).
    assert_eq!(store.fork_from_engine_session_id(fork.id).unwrap(), None);

    assert_eq!(
        store.fork_context(fork.id).unwrap().as_deref(),
        Some("[Context] earlier conversation")
    );
    store.clear_fork_context(fork.id).unwrap();
    assert_eq!(store.fork_context(fork.id).unwrap(), None);
    assert_eq!(store.fork_context(main.id).unwrap(), None);
}

#[test]
fn review_drafts_roundtrip_and_empty_drafts_are_deleted() {
    use hespa_proto::{ReviewDraft, ReviewDraftComment, ReviewSide};

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("bot-review");
    let (_bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "reviewer".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Engineer".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert!(store.review_draft(main.id).unwrap().is_empty());

    let mut draft = ReviewDraft {
        comments: vec![ReviewDraftComment {
            file: "src/lib.rs".to_owned(),
            line: Some(3),
            side: ReviewSide::Old,
            body: "why remove this?".to_owned(),
        }],
        summary: "almost".to_owned(),
        ..ReviewDraft::default()
    };
    assert!(draft.toggle_seen("src/lib.rs", "abc"));
    let saved = store.save_review_draft(main.id, &draft).unwrap();
    assert!(saved.updated_at.is_some());

    let loaded = store.review_draft(main.id).unwrap();
    assert_eq!(loaded.comments, draft.comments);
    assert_eq!(loaded.summary, "almost");
    assert!(loaded.is_seen("src/lib.rs", "abc"));
    assert!(!loaded.is_seen("src/lib.rs", "changed"));
    assert_eq!(
        loaded.wire_comments()[0].body,
        "[deleted L3] why remove this?"
    );

    store
        .save_review_draft(main.id, &ReviewDraft::default())
        .unwrap();
    let rows: i64 = {
        let conn = Connection::open(tmp.path().join("hespa.db")).unwrap();
        conn.query_row("SELECT COUNT(*) FROM review_drafts", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(rows, 0);
}

fn persona_update(persona: &str) -> UpdateBotSpec {
    UpdateBotSpec {
        persona: Some(persona.to_owned()),
        ..Default::default()
    }
}

fn status_of(
    report: &hespa_proto::PersonaSyncReport,
    file: &str,
) -> Option<hespa_proto::PersonaFileStatus> {
    report
        .files
        .iter()
        .find(|f| f.file == file)
        .map(|f| f.status)
}

/// Regression: once Hespa appended an evolved context delta, persona edits silently
/// stopped reaching the persona file.
#[test]
fn persona_edit_reaches_files_with_evo_deltas_and_keeps_managed_blocks_byte_identical() {
    use hespa_proto::PersonaFileStatus;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    fs::write(store.shared_user_md_path(), "- likes tea\n").unwrap();
    let ws = tmp.path().join("evo");
    let bot = seed_bot(&store, &ws, "evo", EngineKind::ClaudeCode);
    let evo = "<!-- hespa:evo:aaaa1111 -->\n### Rule\nRun tests.\n<!-- /hespa:evo:aaaa1111 -->\n\n<!-- hespa:evo:bbbb2222 -->\n### Rule 2\nSmall diffs.\n<!-- /hespa:evo:bbbb2222 -->\n";
    let seeded = fs::read_to_string(ws.join("CLAUDE.md")).unwrap();
    fs::write(ws.join("CLAUDE.md"), format!("{seeded}\n{evo}")).unwrap();
    let tail_before = fs::read_to_string(ws.join("CLAUDE.md"))
        .unwrap()
        .split_once(super::PERSONA_END)
        .unwrap()
        .1
        .to_owned();

    let out = store
        .update_bot_reporting(bot.id, &persona_update("Strict reviewer."))
        .unwrap();
    let report = out.persona_sync.unwrap();
    assert_eq!(
        status_of(&report, "CLAUDE.md"),
        Some(PersonaFileStatus::Updated)
    );
    assert!(report.changed());
    let after = fs::read_to_string(ws.join("CLAUDE.md")).unwrap();
    assert!(after.contains("<!-- hespa:persona -->\nStrict reviewer.\n<!-- /hespa:persona -->"));
    assert!(!after.contains("Helpful reviewer."));
    assert_eq!(after.split_once(super::PERSONA_END).unwrap().1, tail_before);
    assert!(after.contains("<!-- hespa:user-core -->\n- likes tea\n<!-- /hespa:user-core -->"));

    // A second edit keeps applying.
    store.update_bot(bot.id, &persona_update("Third.")).unwrap();
    let third = fs::read_to_string(ws.join("CLAUDE.md")).unwrap();
    assert!(third.contains("\nThird.\n"));
    assert_eq!(third.split_once(super::PERSONA_END).unwrap().1, tail_before);

    // Saving other settings with the same persona touches no file and reports nothing.
    let same = store
        .update_bot_reporting(
            bot.id,
            &UpdateBotSpec {
                persona: Some("Third.".to_owned()),
                effort: Some(ReasoningEffort::High),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(same.persona_sync.is_none());
}

/// Files written before the persona markers existed: a legacy default (also with evo
/// deltas, the owner-reported case) migrates; a hand-edited one is reported and left
/// alone unless forced; every existing engine file is handled, not only the active one.
#[test]
fn persona_edit_migrates_legacy_files_reports_hand_edits_and_covers_every_engine_file() {
    use hespa_proto::PersonaFileStatus;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    // Empty profile: the User Core block stays bare, so whole files compare exactly.
    fs::write(store.shared_user_md_path(), "").unwrap();
    let ws = tmp.path().join("multi");
    let bot = seed_bot(&store, &ws, "multi", EngineKind::ClaudeCode);
    let user_core = "<!-- hespa:user-core -->\n<!-- /hespa:user-core -->";
    let evo = "<!-- hespa:evo:cccc3333 -->\n### Rule\nx\n<!-- /hespa:evo:cccc3333 -->";
    // Legacy default with evo deltas (active engine).
    fs::write(
        ws.join("CLAUDE.md"),
        format!("# multi\n\nHelpful reviewer.\n\n{user_core}\n\n{evo}\n"),
    )
    .unwrap();
    // Legacy default of a previous engine.
    fs::write(
        ws.join("AGENTS.md"),
        format!("# multi\n\nHelpful   reviewer.\n\n{user_core}\n"),
    )
    .unwrap();
    // Hand-edited legacy file.
    let gemini = format!("# multi\n\nMy own Gemini rules.\n\n{user_core}\n\n{evo}\n");
    fs::write(ws.join("GEMINI.md"), &gemini).unwrap();

    let report = store
        .update_bot_reporting(bot.id, &persona_update("Strict reviewer."))
        .unwrap()
        .persona_sync
        .unwrap();
    assert_eq!(
        report.files.first().map(|f| f.file.as_str()),
        Some("CLAUDE.md")
    );
    assert_eq!(
        status_of(&report, "CLAUDE.md"),
        Some(PersonaFileStatus::Updated)
    );
    assert_eq!(
        status_of(&report, "AGENTS.md"),
        Some(PersonaFileStatus::Updated)
    );
    assert_eq!(
        status_of(&report, "GEMINI.md"),
        Some(PersonaFileStatus::HandEdited)
    );
    assert!(report.has_hand_edited());
    let messages = report.skipped_messages();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("GEMINI.md was edited by hand"));
    assert!(messages[0].contains(&ws.join("GEMINI.md").display().to_string()));

    assert_eq!(
        fs::read_to_string(ws.join("CLAUDE.md")).unwrap(),
        format!(
            "# multi\n\n<!-- hespa:persona -->\nStrict reviewer.\n<!-- /hespa:persona -->\n\n{user_core}\n\n{evo}\n"
        )
    );
    assert!(
        fs::read_to_string(ws.join("AGENTS.md"))
            .unwrap()
            .contains("<!-- hespa:persona -->\nStrict reviewer.\n<!-- /hespa:persona -->")
    );
    assert_eq!(fs::read_to_string(ws.join("GEMINI.md")).unwrap(), gemini);

    // The reset: force overwrites only the persona text of the hand-edited file.
    let forced = store
        .update_bot_reporting(
            bot.id,
            &UpdateBotSpec {
                force_persona: true,
                ..Default::default()
            },
        )
        .unwrap()
        .persona_sync
        .unwrap();
    assert_eq!(
        status_of(&forced, "GEMINI.md"),
        Some(PersonaFileStatus::Updated)
    );
    assert_eq!(
        status_of(&forced, "CLAUDE.md"),
        Some(PersonaFileStatus::Unchanged)
    );
    assert_eq!(
        fs::read_to_string(ws.join("GEMINI.md")).unwrap(),
        format!(
            "# multi\n\n<!-- hespa:persona -->\nStrict reviewer.\n<!-- /hespa:persona -->\n\n{user_core}\n\n{evo}\n"
        )
    );

    // A file without any Hespa structure is never written, even when forced.
    let mine = "# Project rules\n\nUse tabs.\n";
    fs::write(ws.join("AGENTS.md"), mine).unwrap();
    let unmanaged = store
        .update_bot_reporting(
            bot.id,
            &UpdateBotSpec {
                persona: Some("Fourth.".to_owned()),
                force_persona: true,
                ..Default::default()
            },
        )
        .unwrap()
        .persona_sync
        .unwrap();
    assert_eq!(
        status_of(&unmanaged, "AGENTS.md"),
        Some(PersonaFileStatus::Unmanaged)
    );
    assert_eq!(fs::read_to_string(ws.join("AGENTS.md")).unwrap(), mine);

    // A deleted active-engine file is recreated on the next persona edit.
    fs::remove_file(ws.join("CLAUDE.md")).unwrap();
    let recreated = store
        .update_bot_reporting(bot.id, &persona_update("Fifth."))
        .unwrap()
        .persona_sync
        .unwrap();
    assert_eq!(
        status_of(&recreated, "CLAUDE.md"),
        Some(PersonaFileStatus::Created)
    );
    assert!(
        fs::read_to_string(ws.join("CLAUDE.md"))
            .unwrap()
            .contains("\nFifth.\n")
    );
}

/// An engine switch alone checks only the new engine's file (seeded when missing).
#[test]
fn engine_switch_seeds_only_the_new_engine_file() {
    use hespa_proto::PersonaFileStatus;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ws = tmp.path().join("switch");
    let bot = seed_bot(&store, &ws, "switch", EngineKind::ClaudeCode);
    fs::write(ws.join("GEMINI.md"), "# notes\n").unwrap();
    let report = store
        .update_bot_reporting(
            bot.id,
            &UpdateBotSpec {
                engine: Some(EngineKind::Codex),
                ..Default::default()
            },
        )
        .unwrap()
        .persona_sync
        .unwrap();
    assert_eq!(report.files.len(), 1);
    assert_eq!(
        status_of(&report, "AGENTS.md"),
        Some(PersonaFileStatus::Created)
    );
    assert!(
        fs::read_to_string(ws.join("AGENTS.md"))
            .unwrap()
            .contains("<!-- hespa:persona -->\nHelpful reviewer.\n<!-- /hespa:persona -->")
    );
}

#[test]
fn channel_chats_are_kept_per_session_and_follow_deletes() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "coder".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::default(),
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let tg = hespa_proto::ChannelKind::Telegram;
    store
        .record_channel_chat(tg, "42", main.id, bot.id)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    store
        .record_channel_chat(tg, "77", main.id, bot.id)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    // Writing again moves the chat to the end (most recent).
    store
        .record_channel_chat(tg, " 42 ", main.id, bot.id)
        .unwrap();
    store
        .record_channel_chat(tg, "  ", main.id, bot.id)
        .unwrap();
    store
        .record_channel_chat(hespa_proto::ChannelKind::Slack, "C1", main.id, bot.id)
        .unwrap();

    let chats = store.list_channel_chats(tg, 10).unwrap();
    let names: Vec<&str> = chats.iter().map(|c| c.chat.as_str()).collect();
    assert_eq!(names, ["77", "42"]);
    assert!(
        chats
            .iter()
            .all(|c| c.session_id == main.id && c.bot_id == bot.id)
    );
    assert_eq!(store.list_channel_chats(tg, 1).unwrap()[0].chat, "42");

    store.delete_bot(bot.id).unwrap();
    assert!(store.list_channel_chats(tg, 10).unwrap().is_empty());
}
