//! Forward-only SQLite schema migrations.
//!
//! Every step runs in its own `BEGIN IMMEDIATE` transaction together with its
//! `PRAGMA user_version` bump and is rolled back on any error, so a failing step leaves
//! the database exactly at the previous version. Before an existing database is
//! upgraded, a consistent `VACUUM INTO` snapshot is written to
//! `<data_dir>/backups/pre-migrate-v<from>-<timestamp>/hespa.db`; if that snapshot
//! fails, the migration (and daemon startup) is aborted instead of risking the data.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::DbError;

pub(super) const CURRENT_SCHEMA_VERSION: i64 = 32;

pub(super) fn migrate(conn: &Connection, db_path: &Path) -> Result<(), DbError> {
    let mut user_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;

    if user_version > CURRENT_SCHEMA_VERSION {
        return Err(DbError::SchemaTooNew {
            found: user_version,
            supported: CURRENT_SCHEMA_VERSION,
        });
    }

    // A fresh database (version 0) has nothing to protect; an existing one is
    // snapshotted before the first schema change touches it.
    if user_version > 0 && user_version < CURRENT_SCHEMA_VERSION {
        let dir = pre_migration_backup(conn, db_path, user_version)?;
        if let Some(data_dir) = db_path.parent() {
            crate::backup::prune_managed_backups(data_dir);
        }
        tracing::info!(
            from = user_version,
            to = CURRENT_SCHEMA_VERSION,
            backup = %dir.display(),
            "migrating hespa.db schema after pre-migration backup"
        );
    }

    if user_version < 1 {
        apply_step(
            conn,
            1,
            "
            CREATE TABLE IF NOT EXISTS bots (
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

            CREATE TABLE IF NOT EXISTS sessions (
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

            CREATE INDEX IF NOT EXISTS idx_sessions_bot ON sessions(bot_id);

            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                ts TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                UNIQUE(session_id, seq)
            );

            CREATE INDEX IF NOT EXISTS idx_events_session_seq ON events(session_id, seq);

            CREATE VIRTUAL TABLE IF NOT EXISTS events_fts USING fts5(
                session_id UNINDEXED,
                bot_id UNINDEXED,
                seq UNINDEXED,
                ts UNINDEXED,
                content
            );

            CREATE TABLE IF NOT EXISTS inbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                delivery_id TEXT NOT NULL UNIQUE,
                text TEXT NOT NULL,
                mode TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                attempts INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_inbox_pending ON inbox(session_id, status, id);
            ",
        )?;
        user_version = 1;
    }

    if user_version < 2 {
        apply_step(
            conn,
            2,
            "
            CREATE TABLE IF NOT EXISTS jobs (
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

            CREATE INDEX IF NOT EXISTS idx_jobs_bot ON jobs(bot_id);
            CREATE INDEX IF NOT EXISTS idx_jobs_due ON jobs(enabled, next_run_at);

            CREATE TABLE IF NOT EXISTS postfach (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                read INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_postfach_created ON postfach(created_at DESC);

            CREATE TABLE IF NOT EXISTS user_core_proposals (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                proposed_text TEXT NOT NULL,
                reason TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_proposals_created ON user_core_proposals(created_at DESC);

            CREATE TABLE IF NOT EXISTS library_items (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(kind, name)
            );

            CREATE TABLE IF NOT EXISTS bot_library (
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                item_id TEXT NOT NULL REFERENCES library_items(id) ON DELETE CASCADE,
                assigned_at TEXT NOT NULL,
                PRIMARY KEY (bot_id, item_id)
            );

            CREATE TABLE IF NOT EXISTS hosts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                ws_url TEXT NOT NULL,
                tailscale_name TEXT,
                created_at TEXT NOT NULL
            );
            ",
        )?;
        user_version = 2;
    }

    if user_version < 3 {
        apply_step(
            conn,
            3,
            "
            ALTER TABLE sessions ADD COLUMN worktree_path TEXT;
            ALTER TABLE sessions ADD COLUMN fork_from_engine_session_id TEXT;
            ALTER TABLE jobs ADD COLUMN pre_check_cmd TEXT;
            ALTER TABLE jobs ADD COLUMN quota_policy TEXT NOT NULL DEFAULT 'skip_when_high';
            ALTER TABLE inbox ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]';
            ",
        )?;
        user_version = 3;
    }

    if user_version < 4 {
        apply_step(
            conn,
            4,
            "
            CREATE TABLE IF NOT EXISTS rooms (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                bot_ids_json TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS room_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
                sender TEXT NOT NULL,
                sender_bot_id TEXT,
                text TEXT NOT NULL,
                ts TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_room_messages_room
                ON room_messages(room_id, id);

            CREATE TABLE IF NOT EXISTS checkpoints (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                git_head TEXT NOT NULL,
                stash_ref TEXT,
                label TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_checkpoints_session
                ON checkpoints(session_id, created_at DESC);

            CREATE TABLE IF NOT EXISTS audit_log (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts TEXT NOT NULL,
                bot_id TEXT,
                session_id TEXT,
                kind TEXT NOT NULL,
                summary TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit_log(ts DESC);
            CREATE INDEX IF NOT EXISTS idx_audit_bot_ts ON audit_log(bot_id, ts DESC);
            ",
        )?;
        user_version = 4;
    }

    if user_version < 5 {
        apply_step(
            conn,
            5,
            "
            ALTER TABLE bots ADD COLUMN effort TEXT NOT NULL DEFAULT 'default';
            ",
        )?;
        user_version = 5;
    }

    if user_version < 6 {
        apply_step(
            conn,
            6,
            "
            CREATE TABLE IF NOT EXISTS session_goals (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
                objective TEXT NOT NULL,
                contract_json TEXT NOT NULL DEFAULT '{}',
                subgoals_json TEXT NOT NULL DEFAULT '[]',
                quality_gates_json TEXT NOT NULL DEFAULT '[]',
                max_turns INTEGER NOT NULL DEFAULT 20,
                turns_used INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'active',
                last_gate_summary TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_session_goals_status
                ON session_goals(status, updated_at DESC);

            CREATE TABLE IF NOT EXISTS session_loops (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
                prompt TEXT NOT NULL,
                interval_secs INTEGER,
                current_delay_secs INTEGER NOT NULL DEFAULT 60,
                max_ticks INTEGER NOT NULL DEFAULT 50,
                ticks_fired INTEGER NOT NULL DEFAULT 0,
                next_run_at TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'active',
                last_reply_hash TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_session_loops_due
                ON session_loops(status, next_run_at ASC);

            CREATE TABLE IF NOT EXISTS kanban_tasks (
                id TEXT PRIMARY KEY,
                board TEXT NOT NULL DEFAULT 'default',
                title TEXT NOT NULL,
                body TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'todo',
                assignee_bot_id TEXT REFERENCES bots(id) ON DELETE SET NULL,
                workspace_mode_json TEXT NOT NULL DEFAULT '{\"kind\":\"bot_cwd\"}',
                worktree_path TEXT,
                session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                goal_mode INTEGER NOT NULL DEFAULT 0,
                quality_gate_cmd TEXT,
                artifacts_json TEXT NOT NULL DEFAULT '[]',
                retries INTEGER NOT NULL DEFAULT 0,
                max_retries INTEGER NOT NULL DEFAULT 2,
                last_error TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_kanban_board_status
                ON kanban_tasks(board, status, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_kanban_session
                ON kanban_tasks(session_id);

            CREATE TABLE IF NOT EXISTS kanban_links (
                task_id TEXT NOT NULL REFERENCES kanban_tasks(id) ON DELETE CASCADE,
                parent_id TEXT NOT NULL REFERENCES kanban_tasks(id) ON DELETE CASCADE,
                PRIMARY KEY (task_id, parent_id)
            );

            CREATE TABLE IF NOT EXISTS kanban_comments (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id TEXT NOT NULL REFERENCES kanban_tasks(id) ON DELETE CASCADE,
                author TEXT NOT NULL,
                body TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_kanban_comments_task
                ON kanban_comments(task_id, id ASC);

            CREATE TABLE IF NOT EXISTS hooks (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                events_json TEXT NOT NULL DEFAULT '[]',
                action_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS deliverables (
                id TEXT PRIMARY KEY,
                session_id TEXT REFERENCES sessions(id) ON DELETE CASCADE,
                path TEXT NOT NULL,
                filename TEXT NOT NULL,
                kind TEXT NOT NULL,
                mime_type TEXT NOT NULL,
                size_bytes INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_deliverables_session
                ON deliverables(session_id, created_at DESC);
            ",
        )?;
        user_version = 6;
    }

    if user_version < 7 {
        apply_step(
            conn,
            7,
            "
            ALTER TABLE kanban_tasks ADD COLUMN reviewer_bot_id TEXT REFERENCES bots(id) ON DELETE SET NULL;
            ALTER TABLE kanban_tasks ADD COLUMN pr_url TEXT;
            ",
        )?;
        user_version = 7;
    }

    if user_version < 8 {
        apply_step(
            conn,
            8,
            "
            ALTER TABLE events ADD COLUMN event_kind TEXT NOT NULL DEFAULT '';
            UPDATE events
               SET event_kind = COALESCE(json_extract(payload_json, '$.kind'), '')
             WHERE event_kind = '';
            CREATE INDEX IF NOT EXISTS idx_events_kind ON events(event_kind);
            ",
        )?;
        user_version = 8;
    }

    if user_version < 9 {
        apply_step(
            conn,
            9,
            "
            ALTER TABLE hosts ADD COLUMN auth_token_env TEXT;
            ALTER TABLE bots ADD COLUMN sandbox_mode TEXT NOT NULL DEFAULT 'off';
            ALTER TABLE bots ADD COLUMN sandbox_image TEXT;
            ALTER TABLE bots ADD COLUMN sandbox_network_none INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE jobs ADD COLUMN scratch TEXT NOT NULL DEFAULT '';
            ALTER TABLE kanban_tasks ADD COLUMN completion_contract TEXT;

            CREATE TABLE IF NOT EXISTS library_item_meta (
                item_id TEXT PRIMARY KEY REFERENCES library_items(id) ON DELETE CASCADE,
                source_url TEXT,
                pinned_sha TEXT,
                requires_bins_json TEXT NOT NULL DEFAULT '[]',
                requires_env_json TEXT NOT NULL DEFAULT '[]',
                requires_os_json TEXT NOT NULL DEFAULT '[]',
                pinned INTEGER NOT NULL DEFAULT 0,
                archived INTEGER NOT NULL DEFAULT 0,
                use_count INTEGER NOT NULL DEFAULT 0,
                last_used_at TEXT
            );

            CREATE TABLE IF NOT EXISTS channel_pairing_codes (
                code TEXT PRIMARY KEY,
                channel TEXT NOT NULL,
                external_id TEXT NOT NULL,
                display_name TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_pairing_expires
                ON channel_pairing_codes(expires_at);
            ",
        )?;
        user_version = 9;
    }

    if user_version < 10 {
        apply_step(
            conn,
            10,
            "
            CREATE TABLE IF NOT EXISTS evolution_episodes (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                fingerprint TEXT NOT NULL,
                tool_name TEXT,
                error_summary TEXT NOT NULL,
                recovery_summary TEXT NOT NULL DEFAULT '',
                occurrences INTEGER NOT NULL DEFAULT 1,
                mined_at TEXT NOT NULL,
                consumed INTEGER NOT NULL DEFAULT 0,
                UNIQUE(session_id, fingerprint)
            );

            CREATE INDEX IF NOT EXISTS idx_evolution_episodes_bot_consumed
                ON evolution_episodes(bot_id, consumed, mined_at DESC);

            CREATE TABLE IF NOT EXISTS evolution_candidates (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                parent_candidate_id TEXT REFERENCES evolution_candidates(id) ON DELETE SET NULL,
                artifact_kind TEXT NOT NULL,
                title TEXT NOT NULL,
                content TEXT NOT NULL,
                hypothesis TEXT NOT NULL,
                evidence_summary TEXT NOT NULL,
                source_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                status TEXT NOT NULL DEFAULT 'candidate',
                pareto_status TEXT NOT NULL DEFAULT 'unmeasured',
                library_item_id TEXT REFERENCES library_items(id) ON DELETE SET NULL,
                uses INTEGER NOT NULL DEFAULT 0,
                clean_turns INTEGER NOT NULL DEFAULT 0,
                error_turns INTEGER NOT NULL DEFAULT 0,
                avg_retries REAL NOT NULL DEFAULT 0.0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_evolution_candidates_bot_status
                ON evolution_candidates(bot_id, status, updated_at DESC);

            CREATE TABLE IF NOT EXISTS evolution_campaigns (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                repo_path TEXT NOT NULL,
                objective TEXT NOT NULL,
                eval_cmd TEXT NOT NULL,
                protected_paths_json TEXT NOT NULL DEFAULT '[]',
                max_generations INTEGER NOT NULL DEFAULT 8,
                current_generation INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_evolution_campaigns_bot
                ON evolution_campaigns(bot_id, updated_at DESC);

            CREATE TABLE IF NOT EXISTS evolution_variants (
                id TEXT PRIMARY KEY,
                campaign_id TEXT NOT NULL REFERENCES evolution_campaigns(id) ON DELETE CASCADE,
                parent_variant_id TEXT REFERENCES evolution_variants(id) ON DELETE SET NULL,
                generation INTEGER NOT NULL,
                branch_name TEXT NOT NULL,
                worktree_path TEXT NOT NULL,
                commit_sha TEXT,
                hypothesis TEXT NOT NULL,
                diff_summary TEXT NOT NULL DEFAULT '',
                eval_passed INTEGER NOT NULL DEFAULT 0,
                score REAL NOT NULL DEFAULT 0.0,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                pareto_frontier INTEGER NOT NULL DEFAULT 0,
                cmp_score REAL NOT NULL DEFAULT 0.0,
                status TEXT NOT NULL DEFAULT 'pending',
                eval_output TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_evolution_variants_campaign_gen
                ON evolution_variants(campaign_id, generation DESC, created_at DESC);
            ",
        )?;
        user_version = 10;
    }

    if user_version < 11 {
        let existing_cols = table_columns(conn, "jobs")?;
        let mut sql = String::new();
        if !existing_cols.contains("action_json") {
            sql.push_str(
                "ALTER TABLE jobs ADD COLUMN action_json TEXT NOT NULL DEFAULT '{\"kind\":\"bot_prompt\"}';\n",
            );
        }
        if !existing_cols.contains("delivery") {
            sql.push_str(
                "ALTER TABLE jobs ADD COLUMN delivery TEXT NOT NULL DEFAULT 'inbox_on_output';\n",
            );
        }
        if !existing_cols.contains("use_local_tz") {
            sql.push_str("ALTER TABLE jobs ADD COLUMN use_local_tz INTEGER NOT NULL DEFAULT 1;\n");
        }
        sql.push_str(
            "
            CREATE TABLE IF NOT EXISTS job_runs (
                id TEXT PRIMARY KEY,
                job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
                bot_id TEXT NOT NULL,
                trigger TEXT NOT NULL,
                outcome TEXT NOT NULL,
                session_id TEXT,
                summary TEXT NOT NULL DEFAULT '',
                started_at TEXT NOT NULL,
                finished_at TEXT,
                duration_ms INTEGER
            );

            CREATE INDEX IF NOT EXISTS idx_job_runs_job_started
                ON job_runs(job_id, started_at DESC);
            ",
        );
        apply_step(conn, 11, &sql)?;
        user_version = 11;
    }

    if user_version < 12 {
        let existing_cols = table_columns(conn, "sessions")?;
        let mut sql = String::new();
        if !existing_cols.contains("pinned") {
            sql.push_str("ALTER TABLE sessions ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;\n");
        }
        if !existing_cols.contains("archived") {
            sql.push_str("ALTER TABLE sessions ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;\n");
        }
        apply_step(conn, 12, &sql)?;
    }

    if user_version < 13 {
        // Durable untrusted taint: once a session or Kanban task has ingested external
        // (webhook / GitHub) content it stays restricted across daemon restarts.
        let session_cols = table_columns(conn, "sessions")?;
        let task_cols = table_columns(conn, "kanban_tasks")?;
        let mut sql = String::new();
        if !session_cols.contains("untrusted") {
            sql.push_str("ALTER TABLE sessions ADD COLUMN untrusted INTEGER NOT NULL DEFAULT 0;\n");
        }
        if !task_cols.contains("untrusted") {
            sql.push_str(
                "ALTER TABLE kanban_tasks ADD COLUMN untrusted INTEGER NOT NULL DEFAULT 0;\n",
            );
        }
        apply_step(conn, 13, &sql)?;
    }

    if user_version < 14 {
        // Provenance of daemon-side shell commands: commands authored by an agent (MCP
        // `schedule_create` / `kanban_create`, `.hespa.toml` gates) never run on the host
        // for a session that carries the untrusted taint.
        let job_cols = table_columns(conn, "jobs")?;
        let task_cols = table_columns(conn, "kanban_tasks")?;
        let goal_cols = table_columns(conn, "session_goals")?;
        let mut sql = String::new();
        if !job_cols.contains("pre_check_origin_session") {
            sql.push_str("ALTER TABLE jobs ADD COLUMN pre_check_origin_session TEXT;\n");
        }
        if !task_cols.contains("quality_gate_from_agent") {
            sql.push_str(
                "ALTER TABLE kanban_tasks ADD COLUMN quality_gate_from_agent INTEGER NOT NULL DEFAULT 0;\n",
            );
        }
        if !goal_cols.contains("gates_from_agent") {
            sql.push_str(
                "ALTER TABLE session_goals ADD COLUMN gates_from_agent INTEGER NOT NULL DEFAULT 0;\n",
            );
        }
        // Existing rows have no recorded provenance. Gates of untrusted tasks came from the
        // agent-writable `.hespa.toml`, and goals of tainted sessions are treated the same
        // way (fail closed); the operator can re-set them from the CLI, TUI or Web.
        sql.push_str(
            "
            UPDATE kanban_tasks SET quality_gate_from_agent = 1
                WHERE untrusted = 1 AND quality_gate_cmd IS NOT NULL;
            UPDATE session_goals SET gates_from_agent = 1
                WHERE session_id IN (SELECT id FROM sessions WHERE untrusted = 1);
            ",
        );
        apply_step(conn, 14, &sql)?;
    }

    if user_version < 15 {
        // Latest engine context-window fill per session (context meter); NULL = unknown.
        let session_cols = table_columns(conn, "sessions")?;
        let mut sql = String::new();
        if !session_cols.contains("context_used_tokens") {
            sql.push_str("ALTER TABLE sessions ADD COLUMN context_used_tokens INTEGER;\n");
        }
        if !session_cols.contains("context_window_tokens") {
            sql.push_str("ALTER TABLE sessions ADD COLUMN context_window_tokens INTEGER;\n");
        }
        apply_step(conn, 15, &sql)?;
    }

    if user_version < 16 {
        // Durable "attended" flag: a message queued by a connected client keeps its
        // person-in-the-loop status across daemon restarts (questions wait for an answer
        // instead of being auto-answered as in unattended runs).
        let inbox_cols = table_columns(conn, "inbox")?;
        let mut sql = String::new();
        if !inbox_cols.contains("attended") {
            sql.push_str("ALTER TABLE inbox ADD COLUMN attended INTEGER NOT NULL DEFAULT 0;\n");
        }
        apply_step(conn, 16, &sql)?;
    }

    if user_version < 17 {
        // ACP agent launch settings for `engine = 'acp'` bots (JSON `AcpAgentConfig`).
        let bot_cols = table_columns(conn, "bots")?;
        let mut sql = String::new();
        if !bot_cols.contains("acp_json") {
            sql.push_str("ALTER TABLE bots ADD COLUMN acp_json TEXT;\n");
        }
        apply_step(conn, 17, &sql)?;
    }

    if user_version < 18 {
        // Needs-You cockpit: acknowledged items (resurface when their stamp changes) and
        // the indexes its narrow per-kind queries use instead of full-history scans.
        apply_step(
            conn,
            18,
            "
            CREATE TABLE IF NOT EXISTS needs_you_dismissals (
                item_key TEXT PRIMARY KEY,
                stamp TEXT NOT NULL,
                dismissed_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_job_runs_outcome_started
                ON job_runs(outcome, started_at DESC);
            CREATE INDEX IF NOT EXISTS idx_kanban_tasks_status
                ON kanban_tasks(status, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_session_goals_status
                ON session_goals(status, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_postfach_unread
                ON postfach(read, created_at DESC);
            ",
        )?;
    }

    if user_version < 19 {
        // Autopilot resilience: parked sessions (rate-limit sit-out), restart-resume
        // counter, staged goal gates and per-worktree port blocks.
        let session_cols = table_columns(conn, "sessions")?;
        let goal_cols = table_columns(conn, "session_goals")?;
        let mut sql = String::new();
        for (col, ddl) in [
            (
                "parked_until",
                "ALTER TABLE sessions ADD COLUMN parked_until TEXT;\n",
            ),
            (
                "park_kind",
                "ALTER TABLE sessions ADD COLUMN park_kind TEXT;\n",
            ),
            (
                "park_reason",
                "ALTER TABLE sessions ADD COLUMN park_reason TEXT;\n",
            ),
            (
                "restart_resumes",
                "ALTER TABLE sessions ADD COLUMN restart_resumes INTEGER NOT NULL DEFAULT 0;\n",
            ),
        ] {
            if !session_cols.contains(col) {
                sql.push_str(ddl);
            }
        }
        if !goal_cols.contains("staged_gates_json") {
            sql.push_str(
                "ALTER TABLE session_goals ADD COLUMN staged_gates_json TEXT NOT NULL DEFAULT '[]';\n",
            );
        }
        sql.push_str(
            "
            CREATE TABLE IF NOT EXISTS worktree_ports (
                worktree_path TEXT PRIMARY KEY,
                slot INTEGER NOT NULL UNIQUE,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS parked_job_runs (
                session_id TEXT PRIMARY KEY,
                run_id TEXT NOT NULL,
                job_name TEXT NOT NULL,
                bot_id TEXT NOT NULL,
                delivery TEXT NOT NULL,
                started_at TEXT NOT NULL,
                nothing_to_do INTEGER NOT NULL DEFAULT 0,
                nothing_to_do_reason TEXT,
                thread_done_summary TEXT
            );
            ",
        );
        apply_step(conn, 19, &sql)?;
    }

    if user_version < 20 {
        // Ship pipeline: per-task PR / CI / merge-queue state and per-board (epic) overrides.
        let kanban_cols = table_columns(conn, "kanban_tasks")?;
        let mut sql = String::new();
        if !kanban_cols.contains("ship_json") {
            sql.push_str(
                "ALTER TABLE kanban_tasks ADD COLUMN ship_json TEXT NOT NULL DEFAULT '{}';\n",
            );
        }
        sql.push_str(
            "CREATE TABLE IF NOT EXISTS kanban_board_settings (
                board TEXT PRIMARY KEY,
                settings_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );\n",
        );
        apply_step(conn, 20, &sql)?;
    }

    if user_version < 21 {
        // Cockpit: why the autopilot stopped an unattended run (shown in Needs-You).
        let session_cols = table_columns(conn, "sessions")?;
        let mut sql = String::new();
        for col in [
            "autopilot_stop",
            "autopilot_stop_detail",
            "autopilot_stop_at",
        ] {
            if !session_cols.contains(col) {
                sql.push_str(&format!("ALTER TABLE sessions ADD COLUMN {col} TEXT;\n"));
            }
        }
        apply_step(conn, 21, &sql)?;
    }

    if user_version < 22 {
        // Assistant delivery: per-job IANA time zone and delivery targets; parked job
        // runs remember their job so delivery and thread archiving survive a restart.
        let job_cols = table_columns(conn, "jobs")?;
        let parked_cols = table_columns(conn, "parked_job_runs")?;
        let mut sql = String::new();
        if !job_cols.contains("timezone") {
            sql.push_str("ALTER TABLE jobs ADD COLUMN timezone TEXT;\n");
        }
        if !job_cols.contains("deliver_to") {
            sql.push_str("ALTER TABLE jobs ADD COLUMN deliver_to TEXT NOT NULL DEFAULT '[]';\n");
        }
        if !parked_cols.contains("job_id") {
            sql.push_str("ALTER TABLE parked_job_runs ADD COLUMN job_id TEXT;\n");
        }
        apply_step(conn, 22, &sql)?;
    }

    if user_version < 23 {
        // Epic plans: a board's DAG of `planned` tasks waits for operator approval.
        apply_step(
            conn,
            23,
            "CREATE TABLE IF NOT EXISTS kanban_plans (
                board TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                session_id TEXT,
                feedback TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_kanban_plans_session ON kanban_plans(session_id);",
        )?;
    }

    if user_version < 24 {
        // Cross-channel identity links (`hespa identity link telegram:1 slack:U2`).
        apply_step(
            conn,
            24,
            "CREATE TABLE IF NOT EXISTS identity_links (
                identity TEXT PRIMARY KEY,
                group_id TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_identity_links_group ON identity_links(group_id);",
        )?;
    }

    if user_version < 25 {
        // Inbox items carry the untrusted taint of their source (feeds, calendars,
        // webhooks, tainted sessions) so digests that summarize them run untrusted.
        let cols = table_columns(conn, "postfach")?;
        let mut sql = String::new();
        if !cols.contains("untrusted") {
            sql.push_str("ALTER TABLE postfach ADD COLUMN untrusted INTEGER NOT NULL DEFAULT 0;\n");
        }
        sql.push_str(
            "UPDATE postfach SET untrusted = 1
                WHERE session_id IN (SELECT id FROM sessions WHERE untrusted != 0);\n",
        );
        apply_step(conn, 25, &sql)?;
    }

    if user_version < 26 {
        // Hub: `@bot@host` requests sent from here and messages peers submitted here.
        apply_step(conn, 26, super::hub::HUB_SCHEMA)?;
    }

    if user_version < 27 {
        // Latest observed usage limits per engine (Quota view, scheduler guardrail).
        apply_step(
            conn,
            27,
            "CREATE TABLE IF NOT EXISTS engine_quotas (
                engine TEXT PRIMARY KEY,
                quota_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )?;
    }

    if user_version < 28 {
        // Per-bot isolated engine profile (Antigravity `--gemini-dir`); NULL follows
        // `[engine.antigravity] isolated_profile`.
        let cols = table_columns(conn, "bots")?;
        let mut sql = String::new();
        if !cols.contains("isolated_profile") {
            sql.push_str("ALTER TABLE bots ADD COLUMN isolated_profile INTEGER;\n");
        }
        apply_step(conn, 28, &sql)?;
    }

    if user_version < 29 {
        // "Fork from here": the conversation up to the fork point, handed to the fork's
        // fresh engine conversation with its first message (then cleared). Unsent diff
        // reviews (comments, summary, files marked seen) per session.
        let cols = table_columns(conn, "sessions")?;
        let mut sql = String::new();
        if !cols.contains("fork_context") {
            sql.push_str("ALTER TABLE sessions ADD COLUMN fork_context TEXT;\n");
        }
        sql.push_str(
            "CREATE TABLE IF NOT EXISTS review_drafts (
                session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                draft_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );\n",
        );
        apply_step(conn, 29, &sql)?;
    }

    if user_version < 30 {
        // Retention and maintenance: per-bot daily usage totals (the Quota view no longer
        // scans every `turn_complete` event, and totals survive pruned history), the
        // maintenance run log, and indexes for the retention queries.
        let cols = table_columns(conn, "sessions")?;
        let mut sql = String::new();
        if !cols.contains("history_pruned_at") {
            sql.push_str("ALTER TABLE sessions ADD COLUMN history_pruned_at TEXT;\n");
        }
        sql.push_str(super::retention::RETENTION_SCHEMA);
        sql.push_str(super::retention::USAGE_BACKFILL);
        apply_step(conn, 30, &sql)?;
    }

    if user_version < 31 {
        // The memory fact a `memory_fact` evolution promotion created, so a rollback
        // invalidates only that fact (it lives in memory.db: no foreign key).
        let cols = table_columns(conn, "evolution_candidates")?;
        let sql = if cols.contains("promoted_fact_id") {
            ""
        } else {
            "ALTER TABLE evolution_candidates ADD COLUMN promoted_fact_id TEXT;"
        };
        apply_step(conn, 31, sql)?;
    }

    if user_version < 32 {
        // The chats each session was paired with (they wrote to it or got it by
        // `/handoff`), so channel bridges deliver its replies across daemon restarts.
        apply_step(
            conn,
            32,
            "CREATE TABLE IF NOT EXISTS channel_session_chats (
                channel TEXT NOT NULL,
                chat TEXT NOT NULL,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                bot_id TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (channel, chat, session_id)
            );
            CREATE INDEX IF NOT EXISTS idx_channel_session_chats_recent
                ON channel_session_chats(channel, updated_at);",
        )?;
    }

    Ok(())
}

/// Writes a consistent snapshot of the database to
/// `<data_dir>/backups/pre-migrate-v<from>-<timestamp>/<db file name>`.
pub(super) fn pre_migration_backup(
    conn: &Connection,
    db_path: &Path,
    from_version: i64,
) -> Result<PathBuf, DbError> {
    let data_dir = db_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = db_path
        .file_name()
        .map_or_else(|| "hespa.db".into(), |n| n.to_string_lossy().into_owned());
    let root = data_dir.join(crate::backup::BACKUPS_DIR_NAME);
    let dir = crate::backup::unique_timestamped_dir(&root, &format!("pre-migrate-v{from_version}"));
    crate::backup::vacuum_into(conn, &dir.join(&file_name)).map_err(|message| {
        DbError::PreMigrationBackup {
            version: from_version,
            message,
        }
    })?;
    Ok(dir)
}

/// Applies one migration step atomically: `sql` and the `user_version` bump commit
/// together or not at all.
pub(super) fn apply_step(conn: &Connection, version: i64, sql: &str) -> Result<(), DbError> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|source| DbError::Migration { version, source })?;
    let result = conn
        .execute_batch(sql)
        .and_then(|()| conn.execute_batch(&format!("PRAGMA user_version = {version};")))
        .and_then(|()| conn.execute_batch("COMMIT;"));
    if let Err(source) = result {
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        return Err(DbError::Migration { version, source });
    }
    Ok(())
}

fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>, DbError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut cols = HashSet::new();
    for row in rows {
        cols.insert(row?);
    }
    Ok(cols)
}
