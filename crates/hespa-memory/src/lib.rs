//! Scientifically grounded Bi-Temporal ACT-R Cognitive Memory Engine for Hespa.
//!
//! Combines four proven principles from 2024–2026 cognitive & LLM-agent research:
//! 1. **Tulving's separation** — semantic facts live separately from immutable episodic
//!    events (while carrying exact `source_session_id` + `source_seq` provenance).
//! 2. **Bi-temporal non-destructive invalidation** (Zep/Graphiti, arXiv:2501.13956) —
//!    every fact tracks `valid_from`/`valid_until` AND `observed_at`. Contradictions
//!    invalidate the older edge rather than leaving both active or erasing history.
//! 3. **ACT-R power-law activation & forgetting** (Anderson) —
//!    `A_i = ln(sum(max(t_j, 1.0)^(-d))) + B_i` (`d = 0.5`), naturally suppressing stale
//!    noise while reinforcing actively useful facts.
//! 4. **1-Hop entity spreading activation + epistemic governance** — links related
//!    entities without unbounded multi-hop cascades, boosts user-`Confirmed` facts over
//!    `Inferred` ones, and never auto-injects blindly into prompts.
//!
//! ## Predicate cardinality
//!
//! Contradiction handling depends on the predicate's [`Cardinality`]. A single-valued
//! (`one`) predicate such as `default_engine` keeps exactly one current object per
//! `(scope, subject, predicate)`, so a new object supersedes the old one. A
//! multi-valued (`many`) predicate such as `likes` accumulates objects: "user likes tea"
//! and "user likes coffee" are both current. Exact duplicates are reinforced in both
//! cases and invalidation stays bi-temporal and non-destructive. Resolution order:
//! explicit per-call value (persisted for the predicate) → stored per-predicate
//! override → [`default_cardinality`] heuristic (unknown predicates stay `one`).
//!
//! ## Schema versioning
//!
//! `memory.db` is versioned with `PRAGMA user_version` ([`MEMORY_SCHEMA_VERSION`]).
//! Every migration step runs in its own transaction and rolls back on error. Before an
//! existing database is upgraded, a `VACUUM INTO` snapshot is written to
//! `<data_dir>/backups/pre-migrate-memory-v<from>-<timestamp>/memory.db`; if that
//! snapshot fails, the store refuses to open instead of migrating unprotected data.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use hespa_proto::{EpistemicState, MemoryFact, MemoryStats, RecalledFact, RememberFactSpec};
use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;
use uuid::Uuid;

/// Standard ACT-R decay exponent (`d = 0.5`).
const ACT_R_DECAY: f64 = 0.5;

/// Damping factor applied to 1-hop entity spreading activation neighbors.
const SPREADING_DAMPING: f64 = 0.35;

/// Minimum score threshold to prevent low-signal noise pollution.
const MIN_RECALL_SCORE: f64 = 0.15;

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("memory fact not found: {0}")]
    NotFound(Uuid),
    #[error("invalid memory fact: {0}")]
    Invalid(String),
    #[error("memory.db schema version {found} is newer than supported version {supported}")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("memory.db migration to version {version} failed and was rolled back: {source}")]
    Migration {
        version: i64,
        #[source]
        source: rusqlite::Error,
    },
    #[error(
        "pre-migration backup of memory.db (schema v{version}) failed, refusing to migrate: {message}"
    )]
    PreMigrationBackup { version: i64, message: String },
}

/// Current `memory.db` schema version (`PRAGMA user_version`).
///
/// - `1`: facts, FTS5 index, and access log (all pre-versioning databases).
/// - `2`: `memory_predicates` per-predicate cardinality overrides.
pub const MEMORY_SCHEMA_VERSION: i64 = 2;

/// How many objects a predicate may hold at the same time for one subject and scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cardinality {
    /// Single-valued: a different object supersedes the current one.
    One,
    /// Multi-valued: different objects are all current at once.
    Many,
}

impl Cardinality {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Many => "many",
        }
    }

    /// Parses `one` / `many` (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "one" | "single" => Some(Self::One),
            "many" | "multi" | "multiple" => Some(Self::Many),
            _ => None,
        }
    }
}

/// Prefixes that mark a predicate as single-valued even if the rest looks multi-valued
/// (`favorite_food`, `primary_language`, `default_engine`, ...).
const SINGLE_VALUED_PREFIXES: &[&str] = &[
    "preferred_",
    "favorite_",
    "favourite_",
    "current_",
    "primary_",
    "default_",
    "main_",
];

/// Predicates that naturally relate one subject to many objects at once.
const MULTI_VALUED_PREDICATES: &[&str] = &[
    "likes",
    "loves",
    "enjoys",
    "dislikes",
    "hates",
    "avoids",
    "knows",
    "speaks",
    "uses",
    "owns",
    "has",
    "has_skill",
    "skills",
    "interested_in",
    "interests",
    "hobbies",
    "member_of",
    "works_on",
    "contributes_to",
    "maintains",
    "depends_on",
    "dependencies",
    "supports",
    "aliases",
    "also_known_as",
    "friend_of",
    "collaborates_with",
    "tags",
    "labels",
    "contains",
    "includes",
    "related_to",
    "allergic_to",
    "follows",
    // Free-form notes (`hespa memory remember "<note>"`, imports): every note stays current.
    "note",
    "notes",
];

/// Prefixes of multi-valued predicate families (`likes_food`, `speaks_language`, ...).
const MULTI_VALUED_PREFIXES: &[&str] = &[
    "likes_",
    "loves_",
    "enjoys_",
    "dislikes_",
    "hates_",
    "knows_",
    "speaks_",
];

/// Normalizes a predicate for cardinality lookup: trimmed, lowercase, `_`-separated.
pub fn normalize_predicate(predicate: &str) -> String {
    let mut out = String::with_capacity(predicate.len());
    for ch in predicate.trim().chars() {
        let mapped = if ch.is_whitespace() || ch == '-' {
            '_'
        } else {
            ch.to_ascii_lowercase()
        };
        if mapped == '_' && out.ends_with('_') {
            continue;
        }
        out.push(mapped);
    }
    out
}

/// Built-in cardinality heuristic used when no explicit override exists.
///
/// Single-valued prefixes (`preferred_`, `favorite_`, `current_`, `primary_`,
/// `default_`, `main_`) win first; then the documented multi-valued predicates and
/// prefixes (`likes`, `knows`, `uses`, `member_of`, `likes_*`, ...) are `Many`;
/// everything else stays `One`, preserving contradiction handling for attribute-like
/// predicates such as `uses_db`, `port`, or `prefers_editor`.
pub fn default_cardinality(predicate: &str) -> Cardinality {
    let p = normalize_predicate(predicate);
    if SINGLE_VALUED_PREFIXES.iter().any(|pre| p.starts_with(pre)) {
        return Cardinality::One;
    }
    if MULTI_VALUED_PREDICATES.contains(&p.as_str())
        || MULTI_VALUED_PREFIXES.iter().any(|pre| p.starts_with(pre))
    {
        return Cardinality::Many;
    }
    Cardinality::One
}

/// Parameters for pull-based hybrid cognitive recall.
#[derive(Debug, Clone)]
pub struct RecallQuery {
    pub query: String,
    pub bot_id: Option<Uuid>,
    /// Optional point-in-time timestamp (`None` = currently valid facts).
    pub as_of: Option<DateTime<Utc>>,
    pub limit: usize,
}

/// Outcome of recording a new fact (reports superseded contradictions for audit).
#[derive(Debug, Clone)]
pub struct RememberOutcome {
    pub fact: MemoryFact,
    pub deduplicated: bool,
    pub superseded_ids: Vec<Uuid>,
    /// Cardinality applied to the fact's predicate for this write.
    pub cardinality: Cardinality,
}

/// Single-owner SQLite-backed bi-temporal ACT-R memory store (`memory.db`).
#[derive(Debug)]
pub struct MemoryStore {
    conn: Mutex<Connection>,
}

impl MemoryStore {
    /// Opens (or initializes and migrates) `memory.db` inside `data_dir`.
    pub fn open(data_dir: &Path) -> Result<Self, MemoryError> {
        fs::create_dir_all(data_dir)?;
        let db_path = data_dir.join("memory.db");
        let conn = Connection::open(&db_path)?;

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            ",
        )?;
        migrate(&conn, &db_path)?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Effective cardinality of `predicate`: stored override, else [`default_cardinality`].
    pub fn predicate_cardinality(&self, predicate: &str) -> Result<Cardinality, MemoryError> {
        let conn = self.lock_conn();
        resolve_cardinality(&conn, predicate)
    }

    /// Persists an explicit cardinality override for `predicate` (all scopes).
    pub fn set_predicate_cardinality(
        &self,
        predicate: &str,
        cardinality: Cardinality,
    ) -> Result<(), MemoryError> {
        let conn = self.lock_conn();
        store_cardinality(&conn, predicate, cardinality)
    }

    /// Records a bi-temporal fact.
    ///
    /// - Identical active triple `(bot_id, subject, predicate, object)` -> reinforces
    ///   activation & optionally promotes `Inferred` → `Confirmed` without duplicating.
    /// - Conflicting active triple with same `(bot_id, subject, predicate)` and different
    ///   `object` -> non-destructively sets `valid_until = valid_from`, `superseded_by = new_id`,
    ///   but only for single-valued predicates (see [`Cardinality`]); multi-valued
    ///   predicates keep every distinct object active.
    pub fn remember(&self, spec: &RememberFactSpec) -> Result<RememberOutcome, MemoryError> {
        self.remember_with_cardinality(spec, None)
    }

    /// Like [`Self::remember`], with an optional explicit predicate cardinality. An
    /// explicit value is persisted as the predicate's override for later writes.
    pub fn remember_with_cardinality(
        &self,
        spec: &RememberFactSpec,
        cardinality: Option<Cardinality>,
    ) -> Result<RememberOutcome, MemoryError> {
        let subject = spec.subject.trim();
        let predicate = spec.predicate.trim();
        let object = spec.object.trim();
        if subject.is_empty() || predicate.is_empty() || object.is_empty() {
            return Err(MemoryError::Invalid(
                "subject, predicate, and object must all be non-empty".to_owned(),
            ));
        }

        let now = Utc::now();
        let valid_from = spec.valid_from.unwrap_or(now);
        let bot_str = spec.bot_id.map(|u| u.to_string());

        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;

        let cardinality = match cardinality {
            Some(explicit) => {
                store_cardinality(&tx, predicate, explicit)?;
                explicit
            }
            None => resolve_cardinality(&tx, predicate)?,
        };

        // Check active facts with same (bot_id, subject, predicate).
        let active_matches =
            find_active_by_subject_predicate(&tx, bot_str.as_deref(), subject, predicate)?;

        // 1. Exact deduplication (case-insensitive object match) -> reinforce instead of duplicate.
        if let Some(existing) = active_matches
            .iter()
            .find(|f| f.object.eq_ignore_ascii_case(object))
        {
            tx.execute(
                "INSERT INTO memory_access_log (fact_id, accessed_at) VALUES (?1, ?2)",
                params![existing.id.to_string(), now.to_rfc3339()],
            )?;
            let new_epistemic = if existing.epistemic == EpistemicState::Confirmed
                || spec.epistemic == EpistemicState::Confirmed
            {
                EpistemicState::Confirmed
            } else {
                EpistemicState::Inferred
            };
            tx.execute(
                "UPDATE memory_facts SET access_count = access_count + 1, epistemic = ?1 WHERE id = ?2",
                params![new_epistemic.as_str(), existing.id.to_string()],
            )?;
            let updated = get_fact_inner(&tx, existing.id)?;
            tx.commit()?;
            return Ok(RememberOutcome {
                fact: updated,
                deduplicated: true,
                superseded_ids: Vec::new(),
                cardinality,
            });
        }

        // 2. Insert new bi-temporal fact.
        let new_id = Uuid::new_v4();
        let base_salience = spec.base_salience.unwrap_or(0.0).clamp(-2.0, 5.0);
        tx.execute(
            "INSERT INTO memory_facts
                (id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                 source_session_id, source_seq, epistemic, base_salience, access_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?10, ?11, 1)",
            params![
                new_id.to_string(),
                bot_str,
                subject,
                predicate,
                object,
                valid_from.to_rfc3339(),
                now.to_rfc3339(),
                spec.source_session_id.map(|u| u.to_string()),
                spec.source_seq,
                spec.epistemic.as_str(),
                base_salience,
            ],
        )?;
        tx.execute(
            "INSERT INTO memory_facts_fts (fact_id, subject, predicate, object) VALUES (?1, ?2, ?3, ?4)",
            params![new_id.to_string(), subject, predicate, object],
        )?;
        tx.execute(
            "INSERT INTO memory_access_log (fact_id, accessed_at) VALUES (?1, ?2)",
            params![new_id.to_string(), now.to_rfc3339()],
        )?;

        // 3. Single-valued predicates: non-destructively invalidate conflicting active
        //    edges and prune them from FTS5. Multi-valued predicates keep them active.
        let mut superseded_ids = Vec::new();
        let conflicting = match cardinality {
            Cardinality::One => active_matches,
            Cardinality::Many => Vec::new(),
        };
        for old in conflicting {
            tx.execute(
                "UPDATE memory_facts
                 SET valid_until = ?1, superseded_by = ?2, invalidation_reason = ?3
                 WHERE id = ?4",
                params![
                    valid_from.to_rfc3339(),
                    new_id.to_string(),
                    format!("superseded by `{object}`"),
                    old.id.to_string(),
                ],
            )?;
            tx.execute(
                "DELETE FROM memory_facts_fts WHERE fact_id = ?1",
                params![old.id.to_string()],
            )?;
            superseded_ids.push(old.id);
        }

        let fact = get_fact_inner(&tx, new_id)?;
        tx.commit()?;
        Ok(RememberOutcome {
            fact,
            deduplicated: false,
            superseded_ids,
            cardinality,
        })
    }

    /// Pull-based hybrid cognitive recall combining BM25 lexical matching,
    /// bi-temporal validity filtering, exact ACT-R activation, epistemic weighting,
    /// and 1-hop entity spreading activation.
    pub fn recall(&self, query: &RecallQuery) -> Result<Vec<RecalledFact>, MemoryError> {
        let now = Utc::now();
        let ref_time = query.as_of.unwrap_or(now);
        let limit = query.limit.clamp(1, 50);

        let tokens = tokenize_query(&query.query);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let conn = self.lock_conn();

        // Step 1: Collect direct lexical candidates via FTS5 OR-query + exact entity match.
        let fts_expr = tokens
            .iter()
            .map(|t| format!("\"{}\"*", t.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR ");

        let mut direct_scores: HashMap<Uuid, f64> = HashMap::new();
        let mut fts_stmt = conn.prepare(
            "SELECT fact_id, bm25(memory_facts_fts) FROM memory_facts_fts
             WHERE memory_facts_fts MATCH ?1
             ORDER BY bm25(memory_facts_fts) ASC
             LIMIT 64",
        )?;
        if let Ok(rows) = fts_stmt.query_map(params![fts_expr], |row| {
            let id_str: String = row.get(0)?;
            let bm25: f64 = row.get(1)?;
            Ok((id_str, bm25))
        }) {
            for row in rows.flatten() {
                if let Ok(fid) = Uuid::parse_str(&row.0) {
                    // SQLite bm25() returns negative scores (more negative = better match).
                    let relevance = (-row.1).max(0.0);
                    let normalized = 1.0 - (-relevance / 4.0).exp();
                    if normalized > 0.0 {
                        direct_scores.insert(fid, normalized);
                    }
                }
            }
        }

        // Also match word-boundary-aware entity tokens so short tokens never substring-match
        // unrelated words (e.g. "is" must not match "redis") and historical as_of recall works
        // even after invalidated facts are pruned from FTS5.
        let all_valid = list_valid_at(&conn, query.bot_id, ref_time)?;
        let valid_by_id: HashMap<Uuid, MemoryFact> =
            all_valid.iter().cloned().map(|f| (f.id, f)).collect();

        for fact in &all_valid {
            let fact_tokens = extract_fact_tokens(fact);
            let hits = tokens
                .iter()
                .filter(|t| fact_matches_token(&fact_tokens, t))
                .count();
            if hits > 0 {
                let ratio = (hits as f64) / (tokens.len() as f64);
                let entry = direct_scores.entry(fact.id).or_insert(0.0);
                if ratio > *entry {
                    *entry = ratio;
                }
            }
        }

        // Batch-load memory_access_log for all valid candidates in one query (zero N+1 queries).
        let valid_ids: Vec<Uuid> = all_valid.iter().map(|f| f.id).collect();
        let access_logs = batch_load_access_logs(&conn, &valid_ids);

        // Step 2: Score direct matches with ACT-R activation + epistemic governance.
        let mut scored: HashMap<Uuid, RecalledFact> = HashMap::new();
        let mut seed_entities: HashSet<String> = HashSet::new();

        for (fid, lex_score) in &direct_scores {
            let Some(fact) = valid_by_id.get(fid) else {
                continue;
            };
            let activation = compute_act_r_activation_from_logs(
                fact,
                access_logs.get(&fact.id).map(Vec::as_slice),
                ref_time,
            );
            let act_norm = act_r_activation_weight(activation);
            let epistemic_boost = match fact.epistemic {
                EpistemicState::Confirmed => 0.25,
                EpistemicState::Inferred => 0.0,
            };
            let total = lex_score * act_norm + epistemic_boost;
            if total >= MIN_RECALL_SCORE {
                seed_entities.insert(fact.subject.to_ascii_lowercase());
                seed_entities.insert(fact.object.to_ascii_lowercase());
                scored.insert(
                    fact.id,
                    RecalledFact {
                        fact: fact.clone(),
                        score: total,
                        activation,
                        hop_distance: 0,
                    },
                );
            }
        }

        // Step 3: 1-hop entity spreading activation over currently valid neighbors.
        if !seed_entities.is_empty() {
            for fact in &all_valid {
                if scored.contains_key(&fact.id) {
                    continue;
                }
                let s_low = fact.subject.to_ascii_lowercase();
                let o_low = fact.object.to_ascii_lowercase();
                if seed_entities.contains(&s_low) || seed_entities.contains(&o_low) {
                    let activation = compute_act_r_activation_from_logs(
                        fact,
                        access_logs.get(&fact.id).map(Vec::as_slice),
                        ref_time,
                    );
                    let act_norm = act_r_activation_weight(activation);
                    let epistemic_boost = match fact.epistemic {
                        EpistemicState::Confirmed => 0.15,
                        EpistemicState::Inferred => 0.0,
                    };
                    let spread_score = SPREADING_DAMPING * act_norm + epistemic_boost;
                    if spread_score >= MIN_RECALL_SCORE {
                        scored.insert(
                            fact.id,
                            RecalledFact {
                                fact: fact.clone(),
                                score: spread_score,
                                activation,
                                hop_distance: 1,
                            },
                        );
                    }
                }
            }
        }

        let mut results: Vec<RecalledFact> = scored.into_values().collect();
        results.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.fact.observed_at.cmp(&a.fact.observed_at))
                .then_with(|| a.fact.id.cmp(&b.fact.id))
        });
        results.truncate(limit);

        // Step 4: ACT-R usage reinforcement on actually recalled facts (live recall only).
        if query.as_of.is_none()
            && !results.is_empty()
            && let Ok(tx) = conn.unchecked_transaction()
        {
            let now_str = now.to_rfc3339();
            for item in &results {
                let fid = item.fact.id.to_string();
                let _ = tx.execute(
                    "INSERT INTO memory_access_log (fact_id, accessed_at) VALUES (?1, ?2)",
                    params![fid, now_str],
                );
                let _ = tx.execute(
                    "UPDATE memory_facts SET access_count = access_count + 1 WHERE id = ?1",
                    params![fid],
                );
            }
            let _ = tx.commit();
        }

        Ok(results)
    }

    /// Looks up a single memory fact by UUID.
    pub fn get_fact(&self, fact_id: Uuid) -> Result<MemoryFact, MemoryError> {
        let conn = self.lock_conn();
        get_fact_inner(&conn, fact_id)
    }

    /// Promotes a fact's epistemic state to `Confirmed` (idempotent user verification).
    pub fn confirm(&self, fact_id: Uuid) -> Result<MemoryFact, MemoryError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE memory_facts
             SET base_salience = CASE
                     WHEN epistemic != 'confirmed' THEN MIN(base_salience + 0.5, 5.0)
                     ELSE base_salience
                 END,
                 epistemic = 'confirmed'
             WHERE id = ?1",
            params![fact_id.to_string()],
        )?;
        if affected == 0 {
            return Err(MemoryError::NotFound(fact_id));
        }
        get_fact_inner(&conn, fact_id)
    }

    /// Non-destructively invalidates an active fact (`valid_until = now`) and prunes it from FTS5.
    /// Preserves the original `valid_until` if the fact was already invalidated.
    pub fn invalidate(
        &self,
        fact_id: Uuid,
        reason: Option<&str>,
    ) -> Result<MemoryFact, MemoryError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let affected = tx.execute(
            "UPDATE memory_facts
             SET valid_until = COALESCE(valid_until, ?1),
                 invalidation_reason = COALESCE(invalidation_reason, ?2)
             WHERE id = ?3",
            params![now, reason.unwrap_or("invalidated"), fact_id.to_string()],
        )?;
        if affected == 0 {
            return Err(MemoryError::NotFound(fact_id));
        }
        tx.execute(
            "DELETE FROM memory_facts_fts WHERE fact_id = ?1",
            params![fact_id.to_string()],
        )?;
        let fact = get_fact_inner(&tx, fact_id)?;
        tx.commit()?;
        Ok(fact)
    }

    /// Returns the full bi-temporal evolution timeline for a subject (and optional predicate).
    pub fn history(
        &self,
        subject: &str,
        predicate: Option<&str>,
    ) -> Result<Vec<MemoryFact>, MemoryError> {
        let conn = self.lock_conn();
        let mut facts = Vec::new();
        if let Some(pred) = predicate {
            let mut stmt = conn.prepare(
                "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                        source_session_id, source_seq, epistemic, base_salience, access_count,
                        superseded_by, invalidation_reason
                 FROM memory_facts
                 WHERE lower(subject) = lower(?1) AND lower(predicate) = lower(?2)
                 ORDER BY valid_from ASC, observed_at ASC",
            )?;
            let rows = stmt.query_map(params![subject.trim(), pred.trim()], row_to_fact)?;
            for r in rows {
                facts.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                        source_session_id, source_seq, epistemic, base_salience, access_count,
                        superseded_by, invalidation_reason
                 FROM memory_facts
                 WHERE lower(subject) = lower(?1)
                 ORDER BY valid_from ASC, observed_at ASC",
            )?;
            let rows = stmt.query_map(params![subject.trim()], row_to_fact)?;
            for r in rows {
                facts.push(r?);
            }
        }
        Ok(facts)
    }

    /// Returns active (`valid_until IS NULL`) facts visible to `bot_id` (bot-scoped and global),
    /// ordered by `base_salience DESC, access_count DESC, observed_at DESC`, capped at `limit`.
    pub fn top_active_facts(
        &self,
        bot_id: Uuid,
        limit: usize,
    ) -> Result<Vec<MemoryFact>, MemoryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn();
        let lim = i64::try_from(limit.min(200)).unwrap_or(200);
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                    source_session_id, source_seq, epistemic, base_salience, access_count,
                    superseded_by, invalidation_reason
             FROM memory_facts
             WHERE (bot_id IS NULL OR bot_id = ?1)
               AND valid_until IS NULL
             ORDER BY base_salience DESC, access_count DESC, observed_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![bot_id.to_string(), lim], row_to_fact)?;
        let mut facts = Vec::new();
        for r in rows {
            facts.push(r?);
        }
        Ok(facts)
    }

    /// Lists facts for inspection in TUI / Web UI / CLI.
    pub fn list_facts(
        &self,
        bot_id: Option<Uuid>,
        include_invalidated: bool,
        limit: u32,
    ) -> Result<Vec<MemoryFact>, MemoryError> {
        let conn = self.lock_conn();
        let lim = i64::from(limit.clamp(1, 200));
        let mut facts = Vec::new();

        let sql = match (bot_id.is_some(), include_invalidated) {
            (true, true) => {
                "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                        source_session_id, source_seq, epistemic, base_salience, access_count,
                        superseded_by, invalidation_reason
                 FROM memory_facts WHERE bot_id IS NULL OR bot_id = ?1
                 ORDER BY observed_at DESC LIMIT ?2"
            }
            (true, false) => {
                "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                        source_session_id, source_seq, epistemic, base_salience, access_count,
                        superseded_by, invalidation_reason
                 FROM memory_facts WHERE (bot_id IS NULL OR bot_id = ?1) AND valid_until IS NULL
                 ORDER BY observed_at DESC LIMIT ?2"
            }
            (false, true) => {
                "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                        source_session_id, source_seq, epistemic, base_salience, access_count,
                        superseded_by, invalidation_reason
                 FROM memory_facts
                 ORDER BY observed_at DESC LIMIT ?1"
            }
            (false, false) => {
                "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                        source_session_id, source_seq, epistemic, base_salience, access_count,
                        superseded_by, invalidation_reason
                 FROM memory_facts WHERE valid_until IS NULL
                 ORDER BY observed_at DESC LIMIT ?1"
            }
        };

        let mut stmt = conn.prepare(sql)?;
        if let Some(bid) = bot_id {
            let rows = stmt.query_map(params![bid.to_string(), lim], row_to_fact)?;
            for r in rows {
                facts.push(r?);
            }
        } else {
            let rows = stmt.query_map(params![lim], row_to_fact)?;
            for r in rows {
                facts.push(r?);
            }
        }
        Ok(facts)
    }

    pub fn stats(&self) -> Result<MemoryStats, MemoryError> {
        let conn = self.lock_conn();
        let (active_facts, invalidated_facts, confirmed_facts, inferred_facts): (
            i64,
            i64,
            i64,
            i64,
        ) = conn.query_row(
            "SELECT
                 COALESCE(SUM(CASE WHEN valid_until IS NULL THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN valid_until IS NOT NULL THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN valid_until IS NULL AND epistemic = 'confirmed' THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN valid_until IS NULL AND epistemic = 'inferred' THEN 1 ELSE 0 END), 0)
             FROM memory_facts",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let total_recalls: i64 =
            conn.query_row("SELECT COUNT(*) FROM memory_access_log", [], |r| r.get(0))?;

        Ok(MemoryStats {
            active_facts: u64::try_from(active_facts.max(0)).unwrap_or(0),
            invalidated_facts: u64::try_from(invalidated_facts.max(0)).unwrap_or(0),
            confirmed_facts: u64::try_from(confirmed_facts.max(0)).unwrap_or(0),
            inferred_facts: u64::try_from(inferred_facts.max(0)).unwrap_or(0),
            total_recalls: u64::try_from(total_recalls.max(0)).unwrap_or(0),
        })
    }

    fn lock_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        match self.conn.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

/// Computes exact ACT-R base-level activation `A_i = ln(sum(max(t_j, 1.0)^(-d))) + B_i`.
pub fn act_r_activation(access_ages_secs: &[f64], base_salience: f64) -> f64 {
    let sum: f64 = access_ages_secs
        .iter()
        .map(|&age| age.max(1.0).powf(-ACT_R_DECAY))
        .sum();
    let safe_sum = sum.max(1e-9);
    safe_sum.ln() + base_salience
}

fn batch_load_access_logs(
    conn: &Connection,
    fact_ids: &[Uuid],
) -> HashMap<Uuid, Vec<DateTime<Utc>>> {
    let mut map: HashMap<Uuid, Vec<DateTime<Utc>>> = HashMap::new();
    if fact_ids.is_empty() {
        return map;
    }

    for chunk in fact_ids.chunks(400) {
        let placeholders = (1..=chunk.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT fact_id, accessed_at FROM memory_access_log WHERE fact_id IN ({placeholders})"
        );
        let id_strings: Vec<String> = chunk.iter().map(Uuid::to_string).collect();
        if let Ok(mut stmt) = conn.prepare(&sql)
            && let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(id_strings.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
        {
            for (fid_str, ts_str) in rows.flatten() {
                if let (Ok(fid), Ok(dt)) = (
                    Uuid::parse_str(&fid_str),
                    DateTime::parse_from_rfc3339(&ts_str),
                ) {
                    map.entry(fid).or_default().push(dt.with_timezone(&Utc));
                }
            }
        }
    }
    map
}

fn compute_act_r_activation_from_logs(
    fact: &MemoryFact,
    logs: Option<&[DateTime<Utc>]>,
    ref_time: DateTime<Utc>,
) -> f64 {
    let mut ages: Vec<f64> = Vec::new();
    if let Some(entries) = logs {
        for dt in entries {
            let secs = (ref_time - *dt).num_seconds().max(1) as f64;
            ages.push(secs);
        }
    }
    if ages.is_empty() {
        let secs = (ref_time - fact.observed_at).num_seconds().max(1) as f64;
        ages.push(secs);
    }
    act_r_activation(&ages, fact.base_salience)
}

fn act_r_activation_weight(activation: f64) -> f64 {
    sigmoid((activation + 4.5) / 2.0)
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

fn tokenize_query(q: &str) -> Vec<String> {
    q.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::trim)
        .filter(|t| t.len() >= 2 && t.chars().any(char::is_alphanumeric))
        .map(str::to_ascii_lowercase)
        .collect()
}

fn extract_fact_tokens(fact: &MemoryFact) -> HashSet<String> {
    let mut tokens = HashSet::new();
    for field in [&fact.subject, &fact.predicate, &fact.object] {
        for raw in field.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
            let low = raw.trim().to_ascii_lowercase();
            if !low.is_empty() {
                tokens.insert(low);
            }
        }
        for part in field.split(|c: char| !c.is_alphanumeric()) {
            let low = part.trim().to_ascii_lowercase();
            if !low.is_empty() {
                tokens.insert(low);
            }
        }
    }
    tokens
}

fn fact_matches_token(fact_tokens: &HashSet<String>, query_token: &str) -> bool {
    if fact_tokens.contains(query_token) {
        return true;
    }
    if query_token.len() >= 4 {
        return fact_tokens.iter().any(|w| w.starts_with(query_token));
    }
    false
}

/// Schema of version 1 (identical to the pre-versioning schema, hence idempotent).
const MEMORY_SCHEMA_V1: &str = "
    CREATE TABLE IF NOT EXISTS memory_facts (
        id TEXT PRIMARY KEY,
        bot_id TEXT,
        subject TEXT NOT NULL,
        predicate TEXT NOT NULL,
        object TEXT NOT NULL,
        valid_from TEXT NOT NULL,
        valid_until TEXT,
        observed_at TEXT NOT NULL,
        source_session_id TEXT,
        source_seq INTEGER,
        epistemic TEXT NOT NULL,
        base_salience REAL NOT NULL DEFAULT 0.0,
        access_count INTEGER NOT NULL DEFAULT 1,
        superseded_by TEXT,
        invalidation_reason TEXT
    );

    CREATE INDEX IF NOT EXISTS idx_mem_subj_pred
        ON memory_facts(lower(subject), lower(predicate));
    CREATE INDEX IF NOT EXISTS idx_mem_valid
        ON memory_facts(valid_until, valid_from);
    CREATE INDEX IF NOT EXISTS idx_mem_bot
        ON memory_facts(bot_id);

    CREATE VIRTUAL TABLE IF NOT EXISTS memory_facts_fts USING fts5(
        fact_id UNINDEXED,
        subject,
        predicate,
        object
    );

    CREATE TABLE IF NOT EXISTS memory_access_log (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        fact_id TEXT NOT NULL REFERENCES memory_facts(id) ON DELETE CASCADE,
        accessed_at TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_mem_access_fact
        ON memory_access_log(fact_id, accessed_at);
";

/// Version 2: explicit per-predicate cardinality overrides (normalized predicate key).
const MEMORY_SCHEMA_V2: &str = "
    CREATE TABLE IF NOT EXISTS memory_predicates (
        predicate TEXT PRIMARY KEY,
        cardinality TEXT NOT NULL CHECK (cardinality IN ('one', 'many')),
        updated_at TEXT NOT NULL
    );
";

/// Brings `memory.db` to [`MEMORY_SCHEMA_VERSION`], one transactional step at a time.
fn migrate(conn: &Connection, db_path: &Path) -> Result<(), MemoryError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > MEMORY_SCHEMA_VERSION {
        return Err(MemoryError::SchemaTooNew {
            found: version,
            supported: MEMORY_SCHEMA_VERSION,
        });
    }
    if version == MEMORY_SCHEMA_VERSION {
        return Ok(());
    }

    // Pre-versioning databases report version 0 but already hold facts.
    let has_existing_data = version > 0 || table_exists(conn, "memory_facts")?;
    if has_existing_data {
        pre_migration_backup(conn, db_path, version)?;
    }

    if version < 1 {
        apply_step(conn, 1, MEMORY_SCHEMA_V1)?;
    }
    if version < 2 {
        apply_step(conn, 2, MEMORY_SCHEMA_V2)?;
    }
    Ok(())
}

/// Applies one migration step atomically together with its `user_version` bump.
fn apply_step(conn: &Connection, version: i64, sql: &str) -> Result<(), MemoryError> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|source| MemoryError::Migration { version, source })?;
    let result = conn
        .execute_batch(sql)
        .and_then(|()| conn.execute_batch(&format!("PRAGMA user_version = {version};")))
        .and_then(|()| conn.execute_batch("COMMIT;"));
    if let Err(source) = result {
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        return Err(MemoryError::Migration { version, source });
    }
    Ok(())
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool, MemoryError> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |row| row.get(0),
    )?;
    Ok(n > 0)
}

/// Writes `<data_dir>/backups/pre-migrate-memory-v<from>-<ts>/memory.db` via `VACUUM INTO`.
fn pre_migration_backup(
    conn: &Connection,
    db_path: &Path,
    from_version: i64,
) -> Result<PathBuf, MemoryError> {
    let fail = |message: String| MemoryError::PreMigrationBackup {
        version: from_version,
        message,
    };
    let data_dir = db_path.parent().unwrap_or_else(|| Path::new("."));
    let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
    let mut dir = data_dir
        .join("backups")
        .join(format!("pre-migrate-memory-v{from_version}-{ts}"));
    if dir.exists() {
        dir = dir.with_file_name(format!(
            "pre-migrate-memory-v{from_version}-{ts}-{}",
            Uuid::new_v4().simple()
        ));
    }
    fs::create_dir_all(&dir).map_err(|e| fail(format!("creating `{}`: {e}", dir.display())))?;
    let dest = dir.join("memory.db");
    let dest_str = dest
        .to_str()
        .ok_or_else(|| fail("backup path is not valid UTF-8".to_owned()))?;
    conn.execute("VACUUM INTO ?1", params![dest_str])
        .map_err(|e| fail(format!("VACUUM INTO `{}`: {e}", dest.display())))?;
    Ok(dir)
}

fn resolve_cardinality(conn: &Connection, predicate: &str) -> Result<Cardinality, MemoryError> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT cardinality FROM memory_predicates WHERE predicate = ?1",
            params![normalize_predicate(predicate)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(stored
        .as_deref()
        .and_then(Cardinality::parse)
        .unwrap_or_else(|| default_cardinality(predicate)))
}

fn store_cardinality(
    conn: &Connection,
    predicate: &str,
    cardinality: Cardinality,
) -> Result<(), MemoryError> {
    let key = normalize_predicate(predicate);
    if key.is_empty() {
        return Err(MemoryError::Invalid(
            "predicate must be non-empty".to_owned(),
        ));
    }
    conn.execute(
        "INSERT INTO memory_predicates (predicate, cardinality, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(predicate) DO UPDATE
            SET cardinality = excluded.cardinality, updated_at = excluded.updated_at",
        params![key, cardinality.as_str(), Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

fn find_active_by_subject_predicate(
    conn: &Connection,
    bot_id: Option<&str>,
    subject: &str,
    predicate: &str,
) -> Result<Vec<MemoryFact>, MemoryError> {
    let mut out = Vec::new();
    if let Some(bid) = bot_id {
        // Strictly scoped to this bot: scoped bot writes NEVER invalidate global facts
        // or other bots' private facts.
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                    source_session_id, source_seq, epistemic, base_salience, access_count,
                    superseded_by, invalidation_reason
             FROM memory_facts
             WHERE bot_id = ?1
               AND lower(subject) = lower(?2) AND lower(predicate) = lower(?3)
               AND valid_until IS NULL",
        )?;
        let rows = stmt.query_map(params![bid, subject, predicate], row_to_fact)?;
        for r in rows {
            out.push(r?);
        }
    } else {
        // Strictly scoped to global facts (bot_id IS NULL): global writes do NOT wipe
        // private bot-scoped facts.
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                    source_session_id, source_seq, epistemic, base_salience, access_count,
                    superseded_by, invalidation_reason
             FROM memory_facts
             WHERE bot_id IS NULL
               AND lower(subject) = lower(?1) AND lower(predicate) = lower(?2)
               AND valid_until IS NULL",
        )?;
        let rows = stmt.query_map(params![subject, predicate], row_to_fact)?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}

fn list_valid_at(
    conn: &Connection,
    bot_id: Option<Uuid>,
    as_of: DateTime<Utc>,
) -> Result<Vec<MemoryFact>, MemoryError> {
    let mut out = Vec::new();
    let ts = as_of.to_rfc3339();
    if let Some(bid) = bot_id {
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                    source_session_id, source_seq, epistemic, base_salience, access_count,
                    superseded_by, invalidation_reason
             FROM memory_facts
             WHERE (bot_id IS NULL OR bot_id = ?1)
               AND valid_from <= ?2
               AND (valid_until IS NULL OR valid_until > ?2)",
        )?;
        let rows = stmt.query_map(params![bid.to_string(), ts], row_to_fact)?;
        for r in rows {
            out.push(r?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                    source_session_id, source_seq, epistemic, base_salience, access_count,
                    superseded_by, invalidation_reason
             FROM memory_facts
             WHERE valid_from <= ?1
               AND (valid_until IS NULL OR valid_until > ?1)",
        )?;
        let rows = stmt.query_map(params![ts], row_to_fact)?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}

fn get_fact_inner(conn: &Connection, fact_id: Uuid) -> Result<MemoryFact, MemoryError> {
    conn.query_row(
        "SELECT id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                source_session_id, source_seq, epistemic, base_salience, access_count,
                superseded_by, invalidation_reason
         FROM memory_facts WHERE id = ?1",
        params![fact_id.to_string()],
        row_to_fact,
    )
    .optional()?
    .ok_or(MemoryError::NotFound(fact_id))
}

fn row_to_fact(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryFact> {
    let id_str: String = row.get(0)?;
    let bot_str: Option<String> = row.get(1)?;
    let subject: String = row.get(2)?;
    let predicate: String = row.get(3)?;
    let object: String = row.get(4)?;
    let valid_from_str: String = row.get(5)?;
    let valid_until_str: Option<String> = row.get(6)?;
    let observed_str: String = row.get(7)?;
    let src_sid_str: Option<String> = row.get(8)?;
    let source_seq: Option<i64> = row.get(9)?;
    let epistemic_str: String = row.get(10)?;
    let base_salience: f64 = row.get(11)?;
    let access_count_i64: i64 = row.get(12)?;
    let superseded_str: Option<String> = row.get(13)?;
    let invalidation_reason: Option<String> = row.get(14)?;

    Ok(MemoryFact {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: bot_str.and_then(|s| Uuid::parse_str(&s).ok()),
        subject,
        predicate,
        object,
        valid_from: parse_ts(&valid_from_str),
        valid_until: valid_until_str.as_deref().map(parse_ts),
        observed_at: parse_ts(&observed_str),
        source_session_id: src_sid_str.and_then(|s| Uuid::parse_str(&s).ok()),
        source_seq,
        epistemic: EpistemicState::parse_str(&epistemic_str),
        base_salience,
        access_count: u32::try_from(access_count_i64.max(0)).unwrap_or(1),
        superseded_by: superseded_str.and_then(|s| Uuid::parse_str(&s).ok()),
        invalidation_reason,
    })
}

fn parse_ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn bitemporal_contradiction_invalidates_old_fact_and_supports_time_travel() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        let t1 = Utc::now() - Duration::days(30);
        let t2 = Utc::now() - Duration::days(1);

        let first = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "hespa".to_owned(),
                predicate: "default_engine".to_owned(),
                object: "OpenClaw".to_owned(),
                valid_from: Some(t1),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap();
        assert!(first.superseded_ids.is_empty());

        let second = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "hespa".to_owned(),
                predicate: "default_engine".to_owned(),
                object: "Claude Code".to_owned(),
                valid_from: Some(t2),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap();
        assert_eq!(second.superseded_ids, vec![first.fact.id]);

        // Current recall returns ONLY "Claude Code" (zero "Both Active" contradiction).
        let now_hits = mem
            .recall(&RecallQuery {
                query: "hespa default_engine".to_owned(),
                bot_id: None,
                as_of: None,
                limit: 5,
            })
            .unwrap();
        assert_eq!(now_hits.len(), 1);
        assert_eq!(now_hits[0].fact.object, "Claude Code");

        // Point-in-time recall 15 days ago returns "OpenClaw".
        let past_hits = mem
            .recall(&RecallQuery {
                query: "hespa default_engine".to_owned(),
                bot_id: None,
                as_of: Some(Utc::now() - Duration::days(15)),
                limit: 5,
            })
            .unwrap();
        assert_eq!(past_hits.len(), 1);
        assert_eq!(past_hits[0].fact.object, "OpenClaw");

        // Full timeline preserves both facts in chronological order.
        let timeline = mem.history("hespa", Some("default_engine")).unwrap();
        assert_eq!(timeline.len(), 2);
        assert!(timeline[0].valid_until.is_some());
        assert!(timeline[1].valid_until.is_none());
    }

    #[test]
    fn act_r_activation_rewards_recency_and_frequency() {
        let stale = act_r_activation(&[86_400.0 * 30.0], 0.0);
        let fresh = act_r_activation(&[60.0], 0.0);
        let reinforced = act_r_activation(&[60.0, 300.0, 3600.0, 7200.0], 0.0);
        assert!(fresh > stale);
        assert!(reinforced > fresh);
    }

    #[test]
    fn spreading_activation_surfaces_1_hop_entity_neighbors() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        mem.remember(&RememberFactSpec {
            bot_id: None,
            subject: "acme-api".to_owned(),
            predicate: "hosted_on".to_owned(),
            object: "prod-node-01".to_owned(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: None,
        })
        .unwrap();
        mem.remember(&RememberFactSpec {
            bot_id: None,
            subject: "prod-node-01".to_owned(),
            predicate: "runs_service".to_owned(),
            object: "plausible-analytics".to_owned(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: None,
        })
        .unwrap();

        let hits = mem
            .recall(&RecallQuery {
                query: "acme-api".to_owned(),
                bot_id: None,
                as_of: None,
                limit: 5,
            })
            .unwrap();
        assert!(
            hits.iter()
                .any(|h| h.fact.object == "prod-node-01" && h.hop_distance == 0)
        );
        assert!(
            hits.iter()
                .any(|h| h.fact.object == "plausible-analytics" && h.hop_distance == 1)
        );
    }

    #[test]
    fn epistemic_confirmation_and_deduplication_work_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        let a = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "alice".to_owned(),
                predicate: "prefers_style".to_owned(),
                object: "concise".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Inferred,
                base_salience: None,
            })
            .unwrap();
        assert!(!a.deduplicated);

        let dup = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "alice".to_owned(),
                predicate: "prefers_style".to_owned(),
                object: "CONCISE".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap();
        assert!(dup.deduplicated);
        assert_eq!(dup.fact.id, a.fact.id);
        assert_eq!(dup.fact.epistemic, EpistemicState::Confirmed);
        assert_eq!(dup.fact.access_count, 2);

        let stats = mem.stats().unwrap();
        assert_eq!(stats.active_facts, 1);
        assert_eq!(stats.confirmed_facts, 1);

        // Confirming an already-confirmed fact is idempotent (does not inflate base_salience).
        let c1 = mem.confirm(a.fact.id).unwrap();
        let c2 = mem.confirm(a.fact.id).unwrap();
        assert!((c1.base_salience - c2.base_salience).abs() < f64::EPSILON);
    }

    #[test]
    fn cross_scope_bitemporal_invalidation_and_as_of_spreading_activation() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        let bot_a = Uuid::new_v4();
        let bot_b = Uuid::new_v4();
        let t1 = Utc::now() - Duration::days(20);
        let t2 = Utc::now() - Duration::days(10);
        let t3 = Utc::now() - Duration::days(2);

        // 1. Seed a global fact (bot_id = None) valid from t1, plus its 1-hop entity neighbor.
        let global_v1 = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "aurora".to_owned(),
                predicate: "uses_db".to_owned(),
                object: "postgres-legacy".to_owned(),
                valid_from: Some(t1),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap();
        let neighbor_v1 = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "postgres-legacy".to_owned(),
                predicate: "hosted_in".to_owned(),
                object: "eu-west-1".to_owned(),
                valid_from: Some(t1),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap();

        // 2. Seed a separate private fact for bot_b that MUST NOT be clobbered by bot_a.
        let bot_b_private = mem
            .remember(&RememberFactSpec {
                bot_id: Some(bot_b),
                subject: "sandbox".to_owned(),
                predicate: "runtime".to_owned(),
                object: "docker".to_owned(),
                valid_from: Some(t1),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Inferred,
                base_salience: None,
            })
            .unwrap();

        // 3. bot_a writes a scoped `aurora uses_db` at t2 -> MUST NOT invalidate global Confirmed fact!
        let bot_a_v2 = mem
            .remember(&RememberFactSpec {
                bot_id: Some(bot_a),
                subject: "aurora".to_owned(),
                predicate: "uses_db".to_owned(),
                object: "sqlite-wal".to_owned(),
                valid_from: Some(t2),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Inferred,
                base_salience: None,
            })
            .unwrap();
        assert!(
            bot_a_v2.superseded_ids.is_empty(),
            "scoped bot write must NEVER invalidate global Confirmed facts"
        );
        assert!(
            mem.get_fact(global_v1.fact.id)
                .unwrap()
                .valid_until
                .is_none(),
            "global Confirmed fact must remain active after scoped bot write"
        );

        mem.remember(&RememberFactSpec {
            bot_id: Some(bot_a),
            subject: "sqlite-wal".to_owned(),
            predicate: "backup_target".to_owned(),
            object: "litestream-s3".to_owned(),
            valid_from: Some(t2),
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: None,
        })
        .unwrap();

        // bot_a writing `sandbox runtime` must NOT supersede bot_b's private fact.
        let bot_a_sandbox = mem
            .remember(&RememberFactSpec {
                bot_id: Some(bot_a),
                subject: "sandbox".to_owned(),
                predicate: "runtime".to_owned(),
                object: "firecracker".to_owned(),
                valid_from: Some(t2),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Inferred,
                base_salience: None,
            })
            .unwrap();
        assert!(
            bot_a_sandbox.superseded_ids.is_empty(),
            "bot_a must not supersede bot_b's scoped fact"
        );
        let b_hits = mem
            .recall(&RecallQuery {
                query: "sandbox runtime".to_owned(),
                bot_id: Some(bot_b),
                as_of: None,
                limit: 5,
            })
            .unwrap();
        assert_eq!(b_hits.len(), 1);
        assert_eq!(b_hits[0].fact.id, bot_b_private.fact.id);

        // 4. Point-in-time `as_of` recall between t1 and t2 with 1-hop spreading activation:
        //    must recall postgres-legacy (hop 0) AND eu-west-1 (hop 1), NOT sqlite-wal or litestream-s3,
        //    and MUST NOT reinforce access_count on historical time-travel recall.
        let stats_before_time_travel = mem.stats().unwrap();
        let past_hits = mem
            .recall(&RecallQuery {
                query: "aurora".to_owned(),
                bot_id: Some(bot_a),
                as_of: Some(Utc::now() - Duration::days(15)),
                limit: 10,
            })
            .unwrap();
        assert!(
            past_hits
                .iter()
                .any(|h| h.fact.id == global_v1.fact.id && h.hop_distance == 0),
            "expected historical direct hit postgres-legacy, got: {past_hits:?}"
        );
        assert!(
            past_hits
                .iter()
                .any(|h| h.fact.id == neighbor_v1.fact.id && h.hop_distance == 1),
            "expected historical 1-hop neighbor eu-west-1, got: {past_hits:?}"
        );
        assert!(
            !past_hits
                .iter()
                .any(|h| h.fact.object == "sqlite-wal" || h.fact.object == "litestream-s3"),
            "future facts must not leak into historical as_of recall"
        );
        assert_eq!(
            mem.stats().unwrap().total_recalls,
            stats_before_time_travel.total_recalls,
            "as_of time-travel recall must not mutate ACT-R access log"
        );

        // 5. Global correction (bot_id = None) at t3 supersedes global_v1 (bot_id = None),
        //    and MUST NOT wipe bot_a's private scoped fact!
        let global_v3 = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "aurora".to_owned(),
                predicate: "uses_db".to_owned(),
                object: "duckdb".to_owned(),
                valid_from: Some(t3),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap();
        assert_eq!(global_v3.superseded_ids, vec![global_v1.fact.id]);
        assert!(
            mem.get_fact(bot_a_v2.fact.id)
                .unwrap()
                .valid_until
                .is_none(),
            "global write must NOT wipe private bot-scoped fact"
        );

        // Live recall for bot_b (which has no private override) returns only duckdb.
        let live_b_hits = mem
            .recall(&RecallQuery {
                query: "aurora uses_db".to_owned(),
                bot_id: Some(bot_b),
                as_of: None,
                limit: 10,
            })
            .unwrap();
        assert_eq!(live_b_hits.len(), 1);
        assert_eq!(live_b_hits[0].fact.object, "duckdb");

        // Complete bi-temporal timeline preserves all 3 edges in chronological order.
        let timeline = mem.history("aurora", Some("uses_db")).unwrap();
        assert_eq!(timeline.len(), 3);
        assert_eq!(timeline[0].object, "postgres-legacy");
        assert_eq!(timeline[0].superseded_by, Some(global_v3.fact.id));
        assert_eq!(timeline[1].object, "sqlite-wal");
        assert!(timeline[1].valid_until.is_none());
        assert_eq!(timeline[2].object, "duckdb");
        assert!(timeline[2].valid_until.is_none());
    }

    #[test]
    fn act_r_forgetting_decays_stale_inferred_facts_below_threshold() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        let old_ts = (Utc::now() - Duration::days(400)).to_rfc3339();
        let stale = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "legacy-widget".to_owned(),
                predicate: "temp_flag".to_owned(),
                object: "enabled".to_owned(),
                valid_from: Some(Utc::now() - Duration::days(400)),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Inferred,
                base_salience: Some(-1.0),
            })
            .unwrap();

        let confirmed_old = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "legacy-widget".to_owned(),
                predicate: "owner".to_owned(),
                object: "platform-team".to_owned(),
                valid_from: Some(Utc::now() - Duration::days(400)),
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap();

        // Backdate observed_at and memory_access_log to 400 days ago.
        {
            let conn = mem.lock_conn();
            for fid in [stale.fact.id, confirmed_old.fact.id] {
                conn.execute(
                    "UPDATE memory_facts SET observed_at = ?1 WHERE id = ?2",
                    params![old_ts, fid.to_string()],
                )
                .unwrap();
                conn.execute(
                    "UPDATE memory_access_log SET accessed_at = ?1 WHERE fact_id = ?2",
                    params![old_ts, fid.to_string()],
                )
                .unwrap();
            }
        }

        // Stale unreinforced inferred fact decays below MIN_RECALL_SCORE and is forgotten!
        let stale_hits = mem
            .recall(&RecallQuery {
                query: "temp_flag enabled".to_owned(),
                bot_id: None,
                as_of: None,
                limit: 5,
            })
            .unwrap();
        assert!(
            stale_hits.is_empty(),
            "stale low-activation inferred fact should decay below MIN_RECALL_SCORE, got: {stale_hits:?}"
        );

        // User-Confirmed fact of the same age is still recalled.
        let confirmed_hits = mem
            .recall(&RecallQuery {
                query: "legacy-widget owner".to_owned(),
                bot_id: None,
                as_of: None,
                limit: 5,
            })
            .unwrap();
        assert_eq!(confirmed_hits.len(), 1);
        assert_eq!(confirmed_hits[0].fact.id, confirmed_old.fact.id);
    }

    #[test]
    fn word_boundary_matching_and_fts5_pruning_on_invalidation() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        let redis_fact = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "redis".to_owned(),
                predicate: "port".to_owned(),
                object: "6379".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap();

        // Short token "is" MUST NOT substring-match "redis".
        let false_hits = mem
            .recall(&RecallQuery {
                query: "is".to_owned(),
                bot_id: None,
                as_of: None,
                limit: 5,
            })
            .unwrap();
        assert!(
            false_hits.is_empty(),
            "query `is` must not match `redis`, got: {false_hits:?}"
        );

        // Exact word match "redis" DOES match.
        let true_hits = mem
            .recall(&RecallQuery {
                query: "redis".to_owned(),
                bot_id: None,
                as_of: None,
                limit: 5,
            })
            .unwrap();
        assert_eq!(true_hits.len(), 1);

        // Invalidating the fact prunes it from memory_facts_fts.
        mem.invalidate(redis_fact.fact.id, Some("migrated"))
            .unwrap();
        let fts_count: i64 = mem
            .lock_conn()
            .query_row(
                "SELECT COUNT(*) FROM memory_facts_fts WHERE fact_id = ?1",
                params![redis_fact.fact.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts_count, 0, "invalidated fact must be pruned from FTS5");
    }

    #[test]
    fn top_active_facts_filters_active_scopes_and_orders_by_salience_access_and_recency() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        let bot_a = Uuid::new_v4();
        let bot_b = Uuid::new_v4();

        // 1. High-salience global fact (must rank #1 for bot_a).
        let global_high = mem
            .remember(&RememberFactSpec {
                bot_id: None,
                subject: "user".to_owned(),
                predicate: "language".to_owned(),
                object: "Rust".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: Some(2.0),
            })
            .unwrap();

        // 2. Same salience (1.0) facts for bot_a: one reinforced (higher access_count), one newer, one older.
        let bot_a_reinforced = mem
            .remember(&RememberFactSpec {
                bot_id: Some(bot_a),
                subject: "repo".to_owned(),
                predicate: "linter".to_owned(),
                object: "clippy -D warnings".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Inferred,
                base_salience: Some(1.0),
            })
            .unwrap();
        // Reinforce via deduplicated remember so access_count becomes 2.
        mem.remember(&RememberFactSpec {
            bot_id: Some(bot_a),
            subject: "repo".to_owned(),
            predicate: "linter".to_owned(),
            object: "clippy -D warnings".to_owned(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Inferred,
            base_salience: Some(1.0),
        })
        .unwrap();

        let bot_a_older = mem
            .remember(&RememberFactSpec {
                bot_id: Some(bot_a),
                subject: "repo".to_owned(),
                predicate: "old_note".to_owned(),
                object: "older".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Inferred,
                base_salience: Some(1.0),
            })
            .unwrap();

        let bot_a_newer = mem
            .remember(&RememberFactSpec {
                bot_id: Some(bot_a),
                subject: "repo".to_owned(),
                predicate: "new_note".to_owned(),
                object: "newer".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Inferred,
                base_salience: Some(1.0),
            })
            .unwrap();

        // Set deterministic distinct observed_at timestamps so recency tie-breaker is unambiguous.
        {
            let conn = mem.lock_conn();
            let older_ts = (Utc::now() - Duration::hours(2)).to_rfc3339();
            let newer_ts = (Utc::now() - Duration::minutes(5)).to_rfc3339();
            conn.execute(
                "UPDATE memory_facts SET observed_at = ?1 WHERE id = ?2",
                params![older_ts, bot_a_older.fact.id.to_string()],
            )
            .unwrap();
            conn.execute(
                "UPDATE memory_facts SET observed_at = ?1 WHERE id = ?2",
                params![newer_ts, bot_a_newer.fact.id.to_string()],
            )
            .unwrap();
        }

        // 3. Invalidated high-salience fact for bot_a (must be excluded).
        let invalidated = mem
            .remember(&RememberFactSpec {
                bot_id: Some(bot_a),
                subject: "user".to_owned(),
                predicate: "deprecated".to_owned(),
                object: "stale".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: Some(5.0),
            })
            .unwrap();
        mem.invalidate(invalidated.fact.id, Some("obsolete"))
            .unwrap();

        // 4. Private high-salience fact for bot_b (must NEVER leak to bot_a).
        mem.remember(&RememberFactSpec {
            bot_id: Some(bot_b),
            subject: "secret".to_owned(),
            predicate: "bot_b_only".to_owned(),
            object: "private".to_owned(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: Some(5.0),
        })
        .unwrap();

        // Zero limit returns empty.
        assert!(mem.top_active_facts(bot_a, 0).unwrap().is_empty());

        // Full active list for bot_a in exact salience -> access_count -> observed_at order.
        let top = mem.top_active_facts(bot_a, 10).unwrap();
        let ids: Vec<Uuid> = top.iter().map(|f| f.id).collect();
        assert_eq!(
            ids,
            vec![
                global_high.fact.id,
                bot_a_reinforced.fact.id,
                bot_a_newer.fact.id,
                bot_a_older.fact.id,
            ]
        );

        // Respects limit cap.
        let capped = mem.top_active_facts(bot_a, 2).unwrap();
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[0].id, global_high.fact.id);
        assert_eq!(capped[1].id, bot_a_reinforced.fact.id);
    }

    fn fact(subject: &str, predicate: &str, object: &str) -> RememberFactSpec {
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

    fn user_version(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    }

    fn pre_migration_dirs(data_dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(data_dir.join("backups"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with("pre-migrate-memory-v")
                    })
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn multi_valued_predicates_accumulate_instead_of_superseding() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        let tea = mem.remember(&fact("user", "likes", "tea")).unwrap();
        let coffee = mem.remember(&fact("user", "Likes", "coffee")).unwrap();
        assert_eq!(coffee.cardinality, Cardinality::Many);
        assert!(coffee.superseded_ids.is_empty());
        assert!(mem.get_fact(tea.fact.id).unwrap().valid_until.is_none());

        // Exact duplicates are still reinforced, not duplicated.
        let again = mem.remember(&fact("user", "likes", "Tea")).unwrap();
        assert!(again.deduplicated);
        assert_eq!(again.fact.id, tea.fact.id);

        let active = mem.history("user", Some("likes")).unwrap();
        assert_eq!(active.len(), 2);
        assert!(active.iter().all(|f| f.valid_until.is_none()));

        // Recall returns both current values.
        let hits = mem
            .recall(&RecallQuery {
                query: "user likes".to_owned(),
                bot_id: None,
                as_of: None,
                limit: 10,
            })
            .unwrap();
        let objects: HashSet<&str> = hits.iter().map(|h| h.fact.object.as_str()).collect();
        assert!(objects.contains("tea") && objects.contains("coffee"));

        // Explicit invalidation still works per fact and keeps history.
        mem.invalidate(tea.fact.id, Some("no longer true")).unwrap();
        let after = mem.get_fact(tea.fact.id).unwrap();
        assert!(after.valid_until.is_some());
        assert!(mem.get_fact(coffee.fact.id).unwrap().valid_until.is_none());
    }

    #[test]
    fn single_valued_predicates_keep_superseding() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();

        let vim = mem
            .remember(&fact("user", "prefers_editor", "vim"))
            .unwrap();
        let helix = mem
            .remember(&fact("user", "prefers_editor", "helix"))
            .unwrap();
        assert_eq!(helix.cardinality, Cardinality::One);
        assert_eq!(helix.superseded_ids, vec![vim.fact.id]);

        // A single-valued prefix wins over a multi-valued family.
        let a = mem.remember(&fact("user", "favorite_likes", "a")).unwrap();
        let b = mem.remember(&fact("user", "favorite_likes", "b")).unwrap();
        assert_eq!(b.superseded_ids, vec![a.fact.id]);
    }

    #[test]
    fn explicit_cardinality_is_persisted_per_predicate() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();
        assert_eq!(
            mem.predicate_cardinality("uses_db").unwrap(),
            Cardinality::One
        );

        let pg = mem
            .remember_with_cardinality(
                &fact("aurora", "uses_db", "postgres"),
                Some(Cardinality::Many),
            )
            .unwrap();
        // Later writes without an explicit value follow the stored override.
        let redis = mem.remember(&fact("aurora", "uses_db", "redis")).unwrap();
        assert_eq!(redis.cardinality, Cardinality::Many);
        assert!(redis.superseded_ids.is_empty());
        assert!(mem.get_fact(pg.fact.id).unwrap().valid_until.is_none());

        // Switching back to `one` supersedes every other active object.
        mem.set_predicate_cardinality("USES_DB", Cardinality::One)
            .unwrap();
        let sqlite = mem.remember(&fact("aurora", "uses_db", "sqlite")).unwrap();
        assert_eq!(sqlite.superseded_ids.len(), 2);
    }

    #[test]
    fn default_cardinality_heuristic_is_documented_and_stable() {
        for p in [
            "likes",
            "Likes",
            "speaks",
            "member of",
            "likes-food",
            "knows_person",
            "note",
            "Notes",
        ] {
            assert_eq!(default_cardinality(p), Cardinality::Many, "{p}");
        }
        for p in [
            "default_engine",
            "favorite_food",
            "prefers_editor",
            "uses_db",
            "port",
            "lives_in",
        ] {
            assert_eq!(default_cardinality(p), Cardinality::One, "{p}");
        }
        assert_eq!(normalize_predicate("  Member -  Of "), "member_of");
        assert_eq!(Cardinality::parse("MANY"), Some(Cardinality::Many));
        assert_eq!(Cardinality::parse("bogus"), None);
    }

    #[test]
    fn fresh_memory_db_is_versioned_without_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::open(tmp.path()).unwrap();
        assert_eq!(user_version(&mem.lock_conn()), MEMORY_SCHEMA_VERSION);
        assert!(pre_migration_dirs(tmp.path()).is_empty());
        drop(mem);
        // Re-opening an up-to-date database is a no-op.
        let _mem = MemoryStore::open(tmp.path()).unwrap();
        assert!(pre_migration_dirs(tmp.path()).is_empty());
    }

    #[test]
    fn legacy_unversioned_memory_db_is_backed_up_and_migrated_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy_id = Uuid::new_v4();
        {
            // Pre-versioning layout: same tables, `user_version = 0`, existing facts.
            let conn = Connection::open(tmp.path().join("memory.db")).unwrap();
            conn.execute_batch(MEMORY_SCHEMA_V1).unwrap();
            let now = Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO memory_facts (id, bot_id, subject, predicate, object, valid_from,
                    observed_at, epistemic) VALUES (?1, NULL, 'user', 'likes', 'tea', ?2, ?2, 'confirmed')",
                params![legacy_id.to_string(), now],
            )
            .unwrap();
            assert_eq!(user_version(&conn), 0);
        }

        let mem = MemoryStore::open(tmp.path()).unwrap();
        assert_eq!(user_version(&mem.lock_conn()), MEMORY_SCHEMA_VERSION);
        assert_eq!(mem.get_fact(legacy_id).unwrap().object, "tea");

        let dirs = pre_migration_dirs(tmp.path());
        assert_eq!(dirs.len(), 1);
        assert!(
            dirs[0]
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("pre-migrate-memory-v0-"))
        );
        let snap = Connection::open(dirs[0].join("memory.db")).unwrap();
        assert_eq!(user_version(&snap), 0);
        let n: i64 = snap
            .query_row("SELECT count(*) FROM memory_facts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);

        // The legacy fact and a new one now coexist (multi-valued `likes`).
        let coffee = mem.remember(&fact("user", "likes", "coffee")).unwrap();
        assert!(coffee.superseded_ids.is_empty());
    }

    #[test]
    fn memory_db_from_newer_hespa_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let conn = Connection::open(tmp.path().join("memory.db")).unwrap();
            conn.execute_batch("PRAGMA user_version = 99;").unwrap();
        }
        let err = MemoryStore::open(tmp.path()).unwrap_err();
        assert!(matches!(err, MemoryError::SchemaTooNew { found: 99, .. }));
    }

    #[test]
    fn failed_memory_pre_migration_backup_refuses_to_migrate() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let conn = Connection::open(tmp.path().join("memory.db")).unwrap();
            conn.execute_batch(MEMORY_SCHEMA_V1).unwrap();
        }
        fs::write(tmp.path().join("backups"), b"not a directory").unwrap();
        let err = MemoryStore::open(tmp.path()).unwrap_err();
        assert!(
            matches!(err, MemoryError::PreMigrationBackup { version: 0, .. }),
            "{err}"
        );
        let conn = Connection::open(tmp.path().join("memory.db")).unwrap();
        assert_eq!(user_version(&conn), 0);
    }

    #[test]
    fn failing_memory_migration_step_rolls_back() {
        let conn = Connection::open_in_memory().unwrap();
        let err = apply_step(&conn, 1, "CREATE TABLE x (a); SELECT * FROM nope;").unwrap_err();
        assert!(matches!(err, MemoryError::Migration { version: 1, .. }));
        assert!(conn.is_autocommit());
        assert_eq!(user_version(&conn), 0);
        assert!(!table_exists(&conn, "x").unwrap());
    }
}
