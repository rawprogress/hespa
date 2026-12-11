//! Search quality, compaction, hard deletion, review and embeddings (schema v3).

use std::collections::HashMap;

use chrono::Duration;
use hespa_proto::MemoryReviewReason;

use super::*;

fn spec(subject: &str, predicate: &str, object: &str) -> RememberFactSpec {
    RememberFactSpec {
        bot_id: None,
        subject: subject.to_owned(),
        predicate: predicate.to_owned(),
        object: object.to_owned(),
        valid_from: None,
        source_session_id: None,
        source_seq: None,
        epistemic: EpistemicState::Confirmed,
        base_salience: None,
    }
}

fn recall(mem: &MemoryStore, query: &str) -> Vec<RecalledFact> {
    mem.recall(&RecallQuery {
        query: query.to_owned(),
        bot_id: None,
        as_of: None,
        limit: 10,
    })
    .unwrap()
}

fn objects(hits: &[RecalledFact]) -> Vec<String> {
    hits.iter().map(|h| h.fact.object.clone()).collect()
}

fn count(mem: &MemoryStore, sql: &str) -> i64 {
    mem.lock_conn().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn unicode_case_folding_dedupes_and_supersedes() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    let first = mem
        .remember(&spec("Müller", "lives_in", "München"))
        .unwrap();
    let again = mem
        .remember(&spec("MÜLLER", "Lives-In", "münchen"))
        .unwrap();
    assert!(again.deduplicated, "Unicode case variants must deduplicate");
    assert_eq!(again.fact.id, first.fact.id);

    let moved = mem.remember(&spec("müller", "lives in", "Berlin")).unwrap();
    assert_eq!(moved.superseded_ids, vec![first.fact.id]);
    assert_eq!(mem.history("MÜLLER", Some("lives_in")).unwrap().len(), 2);
}

#[test]
fn stemmed_folded_and_substring_recall() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    mem.remember(&spec("user", "enjoys", "running marathons"))
        .unwrap();
    mem.remember(&spec("Wohnung", "hat", "drei Häuser"))
        .unwrap();
    mem.remember(&spec("Büro", "hat", "Kaffeemaschine"))
        .unwrap();
    mem.remember(&spec("team", "prefers", "Grüne Tees"))
        .unwrap();
    mem.remember(&spec("redis", "port", "6379")).unwrap();

    assert_eq!(objects(&recall(&mem, "runs")), ["running marathons"]);
    assert_eq!(objects(&recall(&mem, "Haus")), ["drei Häuser"]);
    assert_eq!(objects(&recall(&mem, "MASCHINE")), ["Kaffeemaschine"]);
    assert_eq!(objects(&recall(&mem, "grune tee")), ["Grüne Tees"]);
    assert_eq!(objects(&recall(&mem, "buro")), ["Kaffeemaschine"]);
    // Short words never match inside other words.
    assert!(recall(&mem, "dis").is_empty());
    assert!(recall(&mem, "is").is_empty());
}

#[test]
fn recall_lookups_use_indexes_instead_of_scanning_facts() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    let conn = mem.lock_conn();
    let plans = [
        format!(
            "EXPLAIN QUERY PLAN SELECT f.id FROM memory_search s
             JOIN memory_facts f ON f.doc_id = s.rowid
             WHERE memory_search MATCH 'redis' AND {SCOPE_SQL} LIMIT 10"
        ),
        format!(
            "EXPLAIN QUERY PLAN SELECT f.id FROM memory_trigram t
             JOIN memory_facts f ON f.doc_id = t.rowid
             WHERE memory_trigram MATCH '\"redis\"' AND {SCOPE_SQL} LIMIT 10"
        ),
        format!(
            "EXPLAIN QUERY PLAN SELECT {FACT_COLUMNS_F} FROM memory_facts f
             WHERE (f.subject_key IN ('a', 'b') OR f.object_key IN ('a', 'b')) AND {SCOPE_SQL}"
        ),
        format!(
            "EXPLAIN QUERY PLAN SELECT {FACT_COLUMNS} FROM memory_facts
             WHERE bot_id IS ?2 AND ?1 IS NOT NULL AND subject_key = 'a' AND predicate_key = 'b'
               AND valid_until IS NULL"
        ),
    ];
    for sql in plans {
        let mut stmt = conn.prepare(&sql).unwrap();
        let details: Vec<String> = stmt
            .query_map(params!["2026-01-01T00:00:00+00:00", None::<String>], |r| {
                r.get::<_, String>(3)
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let plan = details.join("\n");
        assert!(
            !details
                .iter()
                .any(|d| d.starts_with("SCAN f") || d.starts_with("SCAN memory_facts")),
            "full scan of memory_facts in:\n{plan}\nfor {sql}"
        );
    }
}

#[test]
fn compaction_bounds_the_log_and_preserves_activation() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    let fact = mem.remember(&spec("api", "port", "8080")).unwrap().fact;
    let now = Utc::now();
    {
        let conn = mem.lock_conn();
        conn.execute("DELETE FROM memory_access_log", []).unwrap();
        // 200 accesses, one every 6 hours over the last 50 days.
        for i in 0..200_i64 {
            conn.execute(
                "INSERT INTO memory_access_log (fact_id, accessed_at) VALUES (?1, ?2)",
                params![
                    fact.id.to_string(),
                    (now - Duration::hours(6 * i + 1)).to_rfc3339()
                ],
            )
            .unwrap();
        }
    }
    let exact = {
        let conn = mem.lock_conn();
        let histories = batch_load_access_history(&conn, &[fact.id]);
        activation_from_history(&fact, histories.get(&fact.id), now)
    };
    let recalls_before = mem.stats().unwrap().total_recalls;

    let report = mem.compact_access_log(16).unwrap();
    assert_eq!(report.facts_compacted, 1);
    assert_eq!(report.rows_removed, 184);
    assert_eq!(count(&mem, "SELECT COUNT(*) FROM memory_access_log"), 16);
    // Idempotent once bounded.
    assert_eq!(mem.compact_access_log(16).unwrap().rows_removed, 0);

    let approx = {
        let conn = mem.lock_conn();
        let histories = batch_load_access_history(&conn, &[fact.id]);
        activation_from_history(&fact, histories.get(&fact.id), now)
    };
    assert!(
        (exact - approx).abs() < 0.05,
        "activation drifted: exact {exact}, compacted {approx}"
    );
    let stats = mem.stats().unwrap();
    assert_eq!(stats.total_recalls, recalls_before);
    assert_eq!(stats.access_log_rows, 16);
}

#[test]
fn forget_hard_deletes_the_whole_history_and_its_traces() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    let vim = mem.remember(&spec("alice", "editor", "vim")).unwrap().fact;
    let neovim = mem
        .remember(&spec("alice", "editor", "neovim"))
        .unwrap()
        .fact;
    let helix = mem
        .remember(&spec("alice", "editor", "helixxyz"))
        .unwrap()
        .fact;
    let keep = mem.remember(&spec("bob", "editor", "emacs")).unwrap().fact;
    mem.store_embeddings(
        "m",
        &[(helix.id, vec![1.0, 0.0]), (keep.id, vec![0.0, 1.0])],
    )
    .unwrap();

    let deleted = mem.forget_hard(neovim.id).unwrap();
    assert_eq!(deleted[0], neovim.id);
    let mut sorted = deleted.clone();
    sorted.sort();
    let mut expected = vec![vim.id, neovim.id, helix.id];
    expected.sort();
    assert_eq!(sorted, expected);

    assert!(mem.history("alice", None).unwrap().is_empty());
    assert!(matches!(
        mem.get_fact(vim.id),
        Err(MemoryError::NotFound(_))
    ));
    assert_eq!(count(&mem, "SELECT COUNT(*) FROM memory_facts"), 1);
    assert_eq!(count(&mem, "SELECT COUNT(*) FROM memory_search"), 1);
    assert_eq!(count(&mem, "SELECT COUNT(*) FROM memory_trigram"), 1);
    assert_eq!(count(&mem, "SELECT COUNT(*) FROM memory_embeddings"), 1);
    assert_eq!(
        count(
            &mem,
            &format!(
                "SELECT COUNT(*) FROM memory_access_log WHERE fact_id != '{}'",
                keep.id
            )
        ),
        0
    );
    let past = mem
        .recall(&RecallQuery {
            query: "helixxyz".to_owned(),
            bot_id: None,
            as_of: Some(Utc::now() - Duration::seconds(1)),
            limit: 5,
        })
        .unwrap();
    assert!(past.is_empty());
    assert!(matches!(
        mem.forget_hard(neovim.id),
        Err(MemoryError::NotFound(_))
    ));

    // Nothing recoverable stays in the database files.
    drop(mem);
    for name in ["memory.db", "memory.db-wal"] {
        if let Ok(bytes) = fs::read(tmp.path().join(name)) {
            assert!(
                !bytes.windows(8).any(|w| w == b"helixxyz"),
                "`{name}` still contains forgotten text"
            );
        }
    }
}

#[test]
fn version_2_databases_are_backfilled_into_the_v3_indexes() {
    let tmp = tempfile::tempdir().unwrap();
    {
        let conn = Connection::open(tmp.path().join("memory.db")).unwrap();
        conn.execute_batch(MEMORY_SCHEMA_V1).unwrap();
        conn.execute_batch(MEMORY_SCHEMA_V2).unwrap();
        conn.execute_batch("PRAGMA user_version = 2;").unwrap();
        let now = Utc::now().to_rfc3339();
        for (id, subject, object) in [
            (Uuid::new_v4(), "Straße", "Hauptstraße 5"),
            (Uuid::new_v4(), "deploy", "Kubernetes clusters"),
        ] {
            conn.execute(
                "INSERT INTO memory_facts (id, subject, predicate, object, valid_from,
                     observed_at, epistemic)
                 VALUES (?1, ?2, 'located_at', ?3, ?4, ?4, 'confirmed')",
                params![id.to_string(), subject, object, now],
            )
            .unwrap();
        }
    }
    let mem = MemoryStore::open(tmp.path()).unwrap();
    assert_eq!(count(&mem, "PRAGMA user_version"), MEMORY_SCHEMA_VERSION);
    assert_eq!(
        count(
            &mem,
            "SELECT COUNT(*) FROM memory_facts WHERE doc_id IS NULL OR subject_key = ''"
        ),
        0
    );
    assert_eq!(objects(&recall(&mem, "STRASSE")), ["Hauptstraße 5"]);
    assert_eq!(objects(&recall(&mem, "cluster")), ["Kubernetes clusters"]);
    // New writes continue after the backfilled document ids.
    mem.remember(&spec("Straße", "located_at", "Ring 1"))
        .unwrap();
    assert_eq!(count(&mem, "SELECT MAX(doc_id) FROM memory_facts"), 3);
}

#[test]
fn review_flags_contradictions_low_confidence_and_stale_facts() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    let bot = Uuid::new_v4();
    mem.remember(&spec("user", "default_engine", "claude"))
        .unwrap();
    let mut scoped = spec("user", "default_engine", "codex");
    scoped.bot_id = Some(bot);
    mem.remember(&scoped).unwrap();
    mem.remember(&spec("user", "likes", "tea")).unwrap();
    mem.remember(&spec("user", "dislikes", "tea")).unwrap();
    let mut guess = spec("user", "timezone", "CET");
    guess.epistemic = EpistemicState::Inferred;
    let guess = mem.remember(&guess).unwrap().fact;
    let old = mem.remember(&spec("api", "port", "8080")).unwrap().fact;

    // Nothing is due today.
    let today = mem.review(None, Utc::now(), 60, 25).unwrap();
    assert_eq!(
        today.count(MemoryReviewReason::Contradiction),
        2,
        "{today:#?}"
    );
    assert_eq!(today.count(MemoryReviewReason::LowConfidence), 0);
    assert_eq!(today.count(MemoryReviewReason::Stale), 0);
    assert_eq!(today.scanned_facts, 6);

    let later = mem
        .review(None, Utc::now() + Duration::days(90), 60, 25)
        .unwrap();
    let reasons: HashMap<Uuid, MemoryReviewReason> =
        later.items.iter().map(|i| (i.fact.id, i.reason)).collect();
    assert_eq!(
        reasons.get(&guess.id),
        Some(&MemoryReviewReason::LowConfidence)
    );
    assert_eq!(reasons.get(&old.id), Some(&MemoryReviewReason::Stale));
    let contradiction = later
        .items
        .iter()
        .find(|i| i.fact.predicate == "likes")
        .unwrap();
    assert!(contradiction.detail.contains("user dislikes tea"));
    assert!(
        later
            .items
            .iter()
            .any(|i| i.detail.contains("global vs bot-scoped"))
    );
    // Each fact is reported at most once.
    assert_eq!(reasons.len(), later.items.len());

    // `stale_after_days = 0` disables the stale check.
    assert!(
        mem.review(None, Utc::now(), 0, 25)
            .unwrap()
            .count(MemoryReviewReason::Stale)
            == 0
    );
}

#[test]
fn embeddings_add_semantic_matches_without_shared_words() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    let car = mem
        .remember(&spec("user", "drives", "Tesla Model 3"))
        .unwrap()
        .fact;
    let pet = mem
        .remember(&spec("user", "owns", "a golden retriever"))
        .unwrap()
        .fact;
    assert_eq!(mem.embedding_counts("toy").unwrap(), (0, 2));
    let pending = mem.pending_embeddings("toy", 10).unwrap();
    assert_eq!(pending.len(), 2);
    assert!(
        pending
            .iter()
            .any(|(_, text)| text == "user drives Tesla Model 3")
    );

    mem.store_embeddings(
        "toy",
        &[(car.id, vec![0.9, 0.1, 0.0]), (pet.id, vec![0.0, 0.2, 0.9])],
    )
    .unwrap();
    assert_eq!(mem.embedding_counts("toy").unwrap(), (2, 0));
    assert!(mem.pending_embeddings("toy", 10).unwrap().is_empty());
    assert_eq!(mem.embedding_counts("other").unwrap(), (0, 2));

    let query = RecallQuery {
        query: "which vehicle".to_owned(),
        bot_id: None,
        as_of: None,
        limit: 5,
    };
    assert!(mem.recall(&query).unwrap().is_empty(), "no lexical overlap");
    let hybrid = mem
        .recall_hybrid(
            &query,
            Some(&QueryEmbedding {
                model: "toy".to_owned(),
                vector: vec![1.0, 0.05, 0.0],
            }),
        )
        .unwrap();
    assert_eq!(objects(&hybrid)[0], "Tesla Model 3");
    assert!(
        !hybrid
            .iter()
            .any(|h| h.fact.id == pet.id && h.hop_distance == 0)
    );

    // Vectors of another model are ignored.
    let other_model = mem
        .recall_hybrid(
            &query,
            Some(&QueryEmbedding {
                model: "other".to_owned(),
                vector: vec![1.0, 0.05, 0.0],
            }),
        )
        .unwrap();
    assert!(other_model.is_empty());
}

#[test]
fn export_facts_lists_every_fact_in_timeline_order() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    for i in 0..250 {
        mem.remember(&spec(
            &format!("svc{i:03}"),
            "port",
            &format!("{}", 8000 + i),
        ))
        .unwrap();
    }
    mem.remember(&spec("svc000", "port", "9999")).unwrap();
    let current = mem.export_facts(None, false).unwrap();
    assert_eq!(current.len(), 250, "export is not capped like list_facts");
    let all = mem.export_facts(None, true).unwrap();
    assert_eq!(all.len(), 251);
    assert_eq!(all[0].object, "8000");
    assert_eq!(all[1].object, "9999");
}

#[test]
fn a_few_thousand_synthetic_facts_keep_precise_recall() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    for i in 0..3_000 {
        mem.remember(&spec(
            &format!("service-{i}"),
            ["port", "owner", "language", "runs_on"][i % 4],
            &format!("value {} {}", ["alpha", "beta", "gamma"][i % 3], i % 97),
        ))
        .unwrap();
    }
    mem.remember(&spec("user", "prefers_editor", "Neovim"))
        .unwrap();
    mem.remember(&spec("Neovim", "config_language", "Lua"))
        .unwrap();
    mem.remember(&spec("Übersetzungen", "gespeichert_in", "Postgres"))
        .unwrap();

    let editor = recall(&mem, "Which editor does the user prefer?");
    assert_eq!(editor[0].fact.object, "Neovim");
    // 1-hop spreading activation reaches the Neovim config through the entity key.
    assert!(
        editor
            .iter()
            .any(|h| h.fact.object == "Lua" && h.hop_distance == 1),
        "{editor:#?}"
    );
    assert_eq!(objects(&recall(&mem, "ubersetzung")), ["Postgres"]);
    assert_eq!(recall(&mem, "gamma").len(), 10);
    assert!(recall(&mem, "nonexistentword").is_empty());
}

/// Found by the feature audit: "Keep" in the memory review (confirm) logged no access, so a
/// stale fact came back in every review.
#[test]
fn confirming_a_stale_fact_takes_it_out_of_the_review() {
    let tmp = tempfile::tempdir().unwrap();
    let mem = MemoryStore::open(tmp.path()).unwrap();
    let fact = mem.remember(&spec("api", "port", "8080")).unwrap().fact;
    let long_ago = (Utc::now() - Duration::days(100)).to_rfc3339();
    for sql in [
        "UPDATE memory_facts SET observed_at = ?1 WHERE id = ?2",
        "UPDATE memory_access_log SET accessed_at = ?1 WHERE fact_id = ?2",
    ] {
        mem.lock_conn()
            .execute(sql, rusqlite::params![long_ago, fact.id.to_string()])
            .unwrap();
    }
    let before = mem.review(None, Utc::now(), 60, 25).unwrap();
    assert_eq!(before.count(MemoryReviewReason::Stale), 1);

    mem.confirm(fact.id).unwrap();
    let after = mem.review(None, Utc::now(), 60, 25).unwrap();
    assert_eq!(after.count(MemoryReviewReason::Stale), 0, "{after:#?}");
}
