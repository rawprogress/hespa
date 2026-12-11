use std::collections::HashSet;
use std::fs;
use std::time::{Duration, SystemTime};

use chrono::Utc;
use hespa_proto::{
    AuthMode, CreateBotSpec, EngineKind, EventPayload, InboxMode, PermissionMode, ReasoningEffort,
    RetentionConfig, TurnUsage,
};
use rusqlite::params;
use uuid::Uuid;

use super::*;
use crate::db::Store;

struct Fixture {
    _tmp: tempfile::TempDir,
    store: Store,
    bot_id: Uuid,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(&tmp.path().join("data")).unwrap();
    let ws = tmp.path().join("ws");
    let (bot, _main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "coder".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Test bot.".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    Fixture {
        _tmp: tmp,
        store,
        bot_id: bot.id,
    }
}

impl Fixture {
    /// A thread with `events` user messages (searchable) and one checkpoint.
    fn thread(&self, title: &str, events: usize) -> Uuid {
        let sess = self.store.create_thread(self.bot_id, title).unwrap();
        for i in 0..events {
            self.store
                .append_event(
                    sess.id,
                    self.bot_id,
                    EventPayload::UserMessage {
                        delivery_id: Uuid::new_v4(),
                        text: format!("{title} message {i} searchable"),
                        attachments: Vec::new(),
                        steered: false,
                        origin: None,
                    },
                )
                .unwrap();
        }
        self.store
            .create_checkpoint(sess.id, 1, "abc123", None, "before turn")
            .unwrap();
        sess.id
    }

    /// Archives `id` and backdates its last activity by `days`.
    fn archive_aged(&self, id: Uuid, days: i64) {
        self.store.set_session_archived(id, true).unwrap();
        self.age(id, days);
    }

    fn age(&self, id: Uuid, days: i64) {
        let ts = (Utc::now() - chrono::Duration::days(days)).to_rfc3339();
        self.store
            .test_conn()
            .execute(
                "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
                params![ts, id.to_string()],
            )
            .unwrap();
    }

    fn count(&self, sql: &str, id: Uuid) -> i64 {
        self.store
            .test_conn()
            .query_row(sql, params![id.to_string()], |row| row.get(0))
            .unwrap()
    }

    fn events(&self, id: Uuid) -> i64 {
        self.count("SELECT COUNT(*) FROM events WHERE session_id = ?1", id)
    }

    fn fts(&self, id: Uuid) -> i64 {
        self.count("SELECT COUNT(*) FROM events_fts WHERE session_id = ?1", id)
    }

    fn checkpoints(&self, id: Uuid) -> i64 {
        self.count("SELECT COUNT(*) FROM checkpoints WHERE session_id = ?1", id)
    }

    fn run(&self, cfg: &RetentionConfig, dry_run: bool) -> MaintenanceReport {
        run_blocking(
            &self.store,
            cfg,
            RunOptions {
                trigger: MaintenanceTrigger::Manual,
                dry_run,
                full_vacuum: false,
            },
        )
        .0
    }
}

#[test]
fn prunes_only_old_archived_unused_threads() {
    let fx = fixture();
    let eligible = fx.thread("eligible", 5);
    fx.archive_aged(eligible, 120);

    let recent = fx.thread("recent", 3);
    fx.archive_aged(recent, 10);

    let open = fx.thread("open", 3);
    fx.age(open, 400);

    let pinned = fx.thread("pinned", 3);
    fx.archive_aged(pinned, 120);
    fx.store
        .test_conn()
        .execute(
            "UPDATE sessions SET pinned = 1 WHERE id = ?1",
            params![pinned.to_string()],
        )
        .unwrap();

    let with_goal = fx.thread("goal", 3);
    fx.archive_aged(with_goal, 120);
    fx.store
        .test_conn()
        .execute(
            "INSERT INTO session_goals (id, session_id, objective, status, created_at, updated_at)
             VALUES (?1, ?2, 'ship it', 'paused', ?3, ?3)",
            params![
                Uuid::new_v4().to_string(),
                with_goal.to_string(),
                Utc::now().to_rfc3339()
            ],
        )
        .unwrap();

    let queued = fx.thread("queued", 3);
    fx.store
        .enqueue_inbox(queued, Uuid::new_v4(), "later", InboxMode::Queue, &[])
        .unwrap();
    fx.archive_aged(queued, 120);

    // History pruning is opt-in.
    assert_eq!(
        fx.run(&RetentionConfig::default(), false).sessions_pruned,
        0
    );
    assert_eq!(fx.events(eligible), 5);
    let cfg = RetentionConfig {
        archived_history_days: 90,
        ..RetentionConfig::default()
    };

    // Dry run: counts, deletes nothing.
    let dry = fx.run(&cfg, true);
    assert!(dry.dry_run);
    assert_eq!(dry.sessions_pruned, 1);
    assert_eq!(dry.events_deleted, 5);
    assert_eq!(dry.checkpoints_deleted, 1);
    assert_eq!(dry.search_rows_deleted, 5);
    assert!(dry.db_bytes_freed > 0);
    assert_eq!(fx.events(eligible), 5);
    assert_eq!(fx.fts(eligible), 5);

    let report = fx.run(&cfg, false);
    assert_eq!(report.sessions_pruned, 1, "{report:?}");
    assert_eq!(report.events_deleted, 5);
    assert_eq!(report.search_rows_deleted, 5);
    assert_eq!(report.checkpoints_deleted, 1);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    // Only the note is left; the thread itself stays.
    assert_eq!(fx.events(eligible), 1);
    assert_eq!(fx.fts(eligible), 0);
    assert_eq!(fx.checkpoints(eligible), 0);
    let tail = fx.store.replay_events(eligible, 0).unwrap();
    assert!(matches!(
        &tail[0].payload,
        EventPayload::SystemNotice { message } if message == PRUNED_NOTE
    ));
    assert_eq!(tail[0].seq, 6, "sequence stays monotonic");
    let sess = fx.store.get_session(eligible).unwrap();
    assert!(sess.archived);

    for kept in [recent, open, pinned, with_goal, queued] {
        assert_eq!(fx.events(kept), 3, "{kept} must keep its history");
        assert_eq!(fx.fts(kept), 3);
        assert_eq!(fx.checkpoints(kept), 1);
    }

    // A second run finds nothing more.
    let again = fx.run(&cfg, false);
    assert_eq!(again.sessions_pruned, 0);
    assert_eq!(again.events_deleted, 0);

    // `0` keeps everything.
    let keep_all = RetentionConfig {
        archived_history_days: 0,
        ..RetentionConfig::default()
    };
    fx.age(recent, 500);
    assert_eq!(fx.run(&keep_all, false).sessions_pruned, 0);
    assert_eq!(fx.events(recent), 3);
}

#[test]
fn removes_search_rows_of_deleted_threads_and_bots() {
    let fx = fixture();
    let thread = fx.thread("gone", 2);
    // Simulate rows left behind by a bot deletion (the cascade skips the FTS table).
    fx.store
        .test_conn()
        .execute(
            "DELETE FROM sessions WHERE id = ?1",
            params![thread.to_string()],
        )
        .unwrap();
    assert_eq!(fx.fts(thread), 2);
    let report = fx.run(&RetentionConfig::default(), false);
    assert_eq!(report.search_rows_deleted, 2);
    assert_eq!(fx.fts(thread), 0);
}

#[test]
fn prunes_read_inbox_finished_queue_and_audit_by_age() {
    let fx = fixture();
    let old = (Utc::now() - chrono::Duration::days(400)).to_rfc3339();
    let main = fx.store.list_sessions(fx.bot_id).unwrap()[0].id;

    let read_old = fx.store.add_postfach(fx.bot_id, None, "a", "b").unwrap();
    let unread_old = fx.store.add_postfach(fx.bot_id, None, "c", "d").unwrap();
    let read_new = fx.store.add_postfach(fx.bot_id, None, "e", "f").unwrap();
    {
        let conn = fx.store.test_conn();
        conn.execute(
            "UPDATE postfach SET read = 1, created_at = ?1 WHERE id = ?2",
            params![old, read_old.id.to_string()],
        )
        .unwrap();
        conn.execute(
            "UPDATE postfach SET created_at = ?1 WHERE id = ?2",
            params![old, unread_old.id.to_string()],
        )
        .unwrap();
        conn.execute(
            "UPDATE postfach SET read = 1 WHERE id = ?1",
            params![read_new.id.to_string()],
        )
        .unwrap();
    }

    let done = fx
        .store
        .enqueue_inbox(main, Uuid::new_v4(), "done", InboxMode::Queue, &[])
        .unwrap()
        .unwrap();
    fx.store.complete_inbox(done.id, true).unwrap();
    let pending = fx
        .store
        .enqueue_inbox(main, Uuid::new_v4(), "pending", InboxMode::Queue, &[])
        .unwrap()
        .unwrap();
    fx.store
        .record_audit(None, None, "test", "old entry")
        .unwrap();
    fx.store
        .record_audit(None, None, "test", "new entry")
        .unwrap();
    {
        let conn = fx.store.test_conn();
        conn.execute(
            "UPDATE inbox SET created_at = ?1 WHERE id IN (?2, ?3)",
            params![old, done.id, pending.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE audit_log SET ts = ?1 WHERE summary = 'old entry'",
            params![old],
        )
        .unwrap();
    }

    let report = fx.run(&RetentionConfig::default(), false);
    assert_eq!(report.inbox_items_deleted, 1);
    assert_eq!(report.queue_rows_deleted, 1);
    assert_eq!(report.audit_rows_deleted, 1);

    let conn = fx.store.test_conn();
    let ids: HashSet<String> = conn
        .prepare("SELECT id FROM postfach")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(ids.contains(&unread_old.id.to_string()));
    assert!(ids.contains(&read_new.id.to_string()));
    assert!(!ids.contains(&read_old.id.to_string()));
    let statuses: Vec<String> = conn
        .prepare("SELECT status FROM inbox")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(statuses, vec!["pending".to_owned()]);
    let audits: Vec<String> = conn
        .prepare("SELECT summary FROM audit_log WHERE kind = 'test'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(audits, vec!["new entry".to_owned()]);
}

#[test]
fn prunes_old_media_only_once_no_thread_history_shows_it() {
    let fx = fixture();
    let media = fx.store.data_dir().join("media").join("telegram");
    fs::create_dir_all(&media).unwrap();
    let old_time = SystemTime::now() - Duration::from_secs(200 * 24 * 3600);
    let write_old = |name: &str| {
        let path = media.join(name);
        fs::write(&path, b"0123456789").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        path
    };
    let stale = write_old("stale.jpg");
    let shown = write_old("shown.jpg");
    let archived = write_old("archived.jpg");
    let fresh = media.join("fresh.jpg");
    fs::write(&fresh, b"new").unwrap();

    let attach = |title: &str, path: &str| {
        let thread = fx.store.create_thread(fx.bot_id, title).unwrap();
        fx.store
            .append_event(
                thread.id,
                fx.bot_id,
                EventPayload::UserMessage {
                    delivery_id: Uuid::new_v4(),
                    steered: false,
                    text: "look".to_owned(),
                    attachments: vec![hespa_proto::Attachment::Image {
                        path: path.to_owned(),
                        media_type: "image/jpeg".to_owned(),
                    }],
                    origin: None,
                },
            )
            .unwrap();
        thread.id
    };
    // Stored through another spelling of the data directory (e.g. a symlink).
    attach("photos", "/elsewhere/hespa-data/media/telegram/shown.jpg");
    let old_thread = attach("old photos", &archived.to_string_lossy());
    fx.archive_aged(old_thread, 200);

    // Defaults: only the file no thread refers to goes; the archived thread keeps its media.
    let dry = fx.run(&RetentionConfig::default(), true);
    assert_eq!(dry.media_files_deleted, 1);
    assert_eq!(dry.media_bytes_deleted, 10);
    assert!(stale.exists());

    let report = fx.run(&RetentionConfig::default(), false);
    assert_eq!(report.media_files_deleted, 1);
    assert!(!stale.exists());
    assert!(shown.exists());
    assert!(archived.exists());
    assert!(fresh.exists());

    // Once the archived thread's history is pruned (opt-in), its media goes too.
    let pruning = RetentionConfig {
        archived_history_days: 90,
        ..RetentionConfig::default()
    };
    let report = fx.run(&pruning, false);
    assert_eq!(report.sessions_pruned, 1);
    assert_eq!(report.media_files_deleted, 1);
    assert!(!archived.exists());
    assert!(shown.exists());
}

#[test]
fn usage_totals_survive_pruned_and_deleted_threads() {
    let fx = fixture();
    let thread = fx.store.create_thread(fx.bot_id, "costly").unwrap();
    for cost in [0.25, 0.5] {
        fx.store
            .append_event(
                thread.id,
                fx.bot_id,
                EventPayload::TurnComplete {
                    usage: TurnUsage {
                        input_tokens: 10,
                        output_tokens: 20,
                        cache_read_tokens: 30,
                        cache_creation_tokens: 40,
                        cost_usd: cost,
                        ..TurnUsage::default()
                    },
                    is_error: false,
                    result_text: None,
                },
            )
            .unwrap();
    }
    let stats = fx.store.compute_quota_stats(80.0, None).unwrap();
    assert_eq!(stats.bot_costs.len(), 1);
    assert_eq!(stats.bot_costs[0].turns, 2);
    assert!((stats.total_cost_usd - 0.75).abs() < 1e-9);
    assert_eq!(stats.bot_costs[0].input_tokens, 20);
    assert!((stats.cache_hit_ratio - 60.0 / 160.0).abs() < 1e-9);

    fx.archive_aged(thread.id, 200);
    let pruning = RetentionConfig {
        archived_history_days: 90,
        ..RetentionConfig::default()
    };
    assert_eq!(fx.run(&pruning, false).sessions_pruned, 1);
    fx.store.delete_session(thread.id).unwrap();
    let after = fx.store.compute_quota_stats(80.0, None).unwrap();
    assert_eq!(after.bot_costs[0].turns, 2);
    assert!((after.total_cost_usd - 0.75).abs() < 1e-9);
}

#[test]
fn records_runs_and_schedules_the_next_one() {
    let fx = fixture();
    assert!(fx.store.last_maintenance_run().unwrap().is_none());
    let mut report = fx.run(&RetentionConfig::default(), false);
    report.trigger = MaintenanceTrigger::Scheduled;
    fx.store.record_maintenance_run(&report).unwrap();
    let last = fx.store.last_maintenance_run().unwrap().unwrap();
    assert_eq!(last.trigger, MaintenanceTrigger::Scheduled);
    let at = fx.store.last_scheduled_maintenance_at().unwrap().unwrap();

    let started = at - chrono::Duration::hours(30);
    let next = next_run_at(Some(at), started, chrono::Duration::minutes(10));
    assert_eq!(next, at + chrono::Duration::hours(24));
    // Right after a restart the first run waits for the startup delay.
    let fresh_start = Utc::now();
    let first = next_run_at(None, fresh_start, chrono::Duration::minutes(10));
    assert_eq!(first, fresh_start + chrono::Duration::minutes(10));
}

#[test]
fn new_databases_use_incremental_vacuum_and_vacuum_converts_old_ones() {
    let fx = fixture();
    assert!(fx.store.db_page_stats().unwrap().incremental);
    fx.store
        .test_conn()
        .execute_batch("PRAGMA auto_vacuum = NONE; VACUUM;")
        .unwrap();
    assert!(!fx.store.db_page_stats().unwrap().incremental);
    let (report, _) = run_blocking(
        &fx.store,
        &RetentionConfig::default(),
        RunOptions {
            trigger: MaintenanceTrigger::Manual,
            dry_run: false,
            full_vacuum: true,
        },
    );
    assert!(report.vacuumed, "{report:?}");
    assert!(fx.store.db_page_stats().unwrap().incremental);
}

#[test]
fn rotates_the_log_by_size_and_keeps_n_files() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("daemon.log");
    assert!(!rotate_log_if_needed(&log, 10, 2).unwrap(), "missing file");
    fs::write(&log, b"0123456789").unwrap();
    assert!(
        !rotate_log_if_needed(&log, 10, 2).unwrap(),
        "not above the limit"
    );

    for round in 0..4 {
        fs::write(&log, format!("round {round} with enough bytes")).unwrap();
        assert!(rotate_log_if_needed(&log, 10, 2).unwrap());
        assert_eq!(fs::metadata(&log).unwrap().len(), 0, "truncated in place");
    }
    let rotated = |n: u32| tmp.path().join(format!("daemon.log.{n}"));
    assert_eq!(
        fs::read_to_string(rotated(1)).unwrap(),
        "round 3 with enough bytes"
    );
    assert_eq!(
        fs::read_to_string(rotated(2)).unwrap(),
        "round 2 with enough bytes"
    );
    assert!(!rotated(3).exists());

    // Lowering `keep` removes the extra files; `0` only truncates.
    fs::write(&log, b"more than ten bytes").unwrap();
    assert!(rotate_log_if_needed(&log, 10, 0).unwrap());
    assert!(!rotated(1).exists() && !rotated(2).exists());
    // `max_bytes = 0` disables rotation.
    fs::write(&log, b"more than ten bytes").unwrap();
    assert!(!rotate_log_if_needed(&log, 0, 2).unwrap());
}

#[test]
fn appended_writes_continue_after_copy_truncate() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("daemon.log");
    let mut writer = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .unwrap();
    writer.write_all(b"before rotation, long line\n").unwrap();
    assert!(rotate_log_if_needed(&log, 8, 1).unwrap());
    writer.write_all(b"after\n").unwrap();
    assert_eq!(fs::read_to_string(&log).unwrap(), "after\n");
}

#[tokio::test]
async fn releases_checkpoint_refs_of_pruned_checkpoints_in_both_layouts() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "init",
    ]);
    let (session, flat, nested, kept) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let prefix = crate::worktree::CHECKPOINT_REF_PREFIX;
    for name in [
        format!("{prefix}{flat}"),
        format!("{prefix}{session}/{nested}"),
        format!("{prefix}{session}/{kept}"),
    ] {
        git(&["update-ref", &name, "HEAD"]);
    }

    crate::worktree::release_checkpoint_refs(repo, &[flat, nested]).await;

    let left = git(&["for-each-ref", "--format=%(refname)", prefix]);
    assert_eq!(left.trim(), format!("{prefix}{session}/{kept}"));
}

/// Q13 measurement: `HESPA_BENCH_DATA_DIR=<dir with a copy of hespa.db> cargo test -p
/// hespa-daemon --release --lib quota_stats_benchmark -- --ignored --nocapture`. Opens
/// (and migrates) the copy, then times the former full scan of `turn_complete` events
/// against the `usage_daily` aggregate and checks both agree.
#[test]
#[ignore = "needs HESPA_BENCH_DATA_DIR"]
fn quota_stats_benchmark() {
    use std::time::Instant;
    let Ok(dir) = std::env::var("HESPA_BENCH_DATA_DIR") else {
        return;
    };
    let opened = Instant::now();
    let store = Store::open(std::path::Path::new(&dir)).unwrap();
    println!("open + migrate: {:?}", opened.elapsed());

    let full_scan = || {
        let conn = store.test_conn();
        let mut stmt = conn
            .prepare(
                "SELECT s.bot_id, e.payload_json FROM events e
                 INNER JOIN sessions s ON s.id = e.session_id
                 WHERE e.event_kind = 'turn_complete'",
            )
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let (mut turns, mut cost) = (0_u64, 0.0_f64);
        while let Some(row) = rows.next().unwrap() {
            let payload: String = row.get(1).unwrap();
            if let Ok(EventPayload::TurnComplete { usage, .. }) =
                serde_json::from_str::<EventPayload>(&payload)
            {
                turns += 1;
                cost += usage.cost_usd;
            }
        }
        (turns, cost)
    };
    let time = |f: &dyn Fn() -> (u64, f64)| {
        let mut best = Duration::MAX;
        let mut out = (0, 0.0);
        for _ in 0..5 {
            let start = Instant::now();
            out = f();
            best = best.min(start.elapsed());
        }
        (best, out)
    };
    let (old_time, (old_turns, old_cost)) = time(&full_scan);
    let (new_time, (new_turns, new_cost)) = time(&|| {
        let stats = store.compute_quota_stats(80.0, None).unwrap();
        (
            stats.bot_costs.iter().map(|b| b.turns).sum(),
            stats.total_cost_usd,
        )
    });
    let events: i64 = store
        .test_conn()
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap();
    let rows: i64 = store
        .test_conn()
        .query_row("SELECT COUNT(*) FROM usage_daily", [], |r| r.get(0))
        .unwrap();
    println!(
        "events={events} turn_complete={old_turns} usage_daily_rows={rows}\n\
         full scan: {old_time:?} (best of 5)\naggregate: {new_time:?} (best of 5)\n\
         cost old={old_cost:.4} new={new_cost:.4}"
    );
    assert_eq!(old_turns, new_turns);
    assert!((old_cost - new_cost).abs() < 1e-6 * old_cost.max(1.0));
}
