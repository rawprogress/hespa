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

pub mod export;
mod review;
pub mod text;
mod vector;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use hespa_proto::{
    EpistemicState, MemoryCompaction, MemoryFact, MemoryReviewReport, MemoryStats, RecalledFact,
    RememberFactSpec,
};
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
/// - `3`: Unicode-folded keys, stemmed-term and trigram FTS5 indexes, compacted
///   access-log summaries, and the optional `memory_embeddings` table.
pub const MEMORY_SCHEMA_VERSION: i64 = 3;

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
            ch
        };
        if mapped == '_' && out.ends_with('_') {
            continue;
        }
        out.extend(mapped.to_lowercase());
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

/// A recall query's embedding from the configured `/v1/embeddings` model.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryEmbedding {
    pub model: String,
    pub vector: Vec<f32>,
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

        // `secure_delete` zeroes freed pages so `forget_hard` and access-log compaction
        // leave no recoverable fact text behind in the database file.
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            PRAGMA secure_delete = ON;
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
    ///   Comparison is Unicode case-insensitive (`Müller` = `MÜLLER`).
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
        let subject_key = text::fold_key(subject);
        let predicate_key = predicate_key(predicate);
        let object_key = text::fold_key(object);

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
        let active_matches = find_active_by_subject_predicate(
            &tx,
            bot_str.as_deref(),
            &subject_key,
            &predicate_key,
        )?;

        // 1. Exact deduplication (Unicode case-insensitive object match) -> reinforce.
        if let Some(existing) = active_matches
            .iter()
            .find(|f| text::fold_key(&f.object) == object_key)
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

        // 2. Insert new bi-temporal fact and index it.
        let new_id = Uuid::new_v4();
        let doc_id = next_doc_id(&tx)?;
        let base_salience = spec.base_salience.unwrap_or(0.0).clamp(-2.0, 5.0);
        tx.execute(
            "INSERT INTO memory_facts
                (id, bot_id, subject, predicate, object, valid_from, valid_until, observed_at,
                 source_session_id, source_seq, epistemic, base_salience, access_count,
                 doc_id, subject_key, predicate_key, object_key)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?10, ?11, 1, ?12, ?13, ?14, ?15)",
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
                doc_id,
                subject_key,
                predicate_key,
                object_key,
            ],
        )?;
        index_fact(&tx, doc_id, subject, predicate, object)?;
        tx.execute(
            "INSERT INTO memory_access_log (fact_id, accessed_at) VALUES (?1, ?2)",
            params![new_id.to_string(), now.to_rfc3339()],
        )?;

        // 3. Single-valued predicates: non-destructively invalidate conflicting active
        //    edges. Multi-valued predicates keep them active. Invalidated facts stay in
        //    the search index so `as_of` recall finds them; validity is filtered in SQL.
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

    /// Pull-based hybrid cognitive recall combining indexed lexical matching (BM25 over
    /// Unicode-folded, stemmed terms plus trigram substring matches), bi-temporal
    /// validity filtering, exact ACT-R activation, epistemic weighting, and 1-hop entity
    /// spreading activation. Every step is an index lookup: no full scan of the facts.
    pub fn recall(&self, query: &RecallQuery) -> Result<Vec<RecalledFact>, MemoryError> {
        self.recall_hybrid(query, None)
    }

    /// [`Self::recall`] with optional semantic ranking: when `embedding` is given, facts
    /// embedded with the same model add their cosine similarity to the lexical relevance
    /// (probabilistic OR), so paraphrases without shared words are recalled too.
    pub fn recall_hybrid(
        &self,
        query: &RecallQuery,
        embedding: Option<&QueryEmbedding>,
    ) -> Result<Vec<RecalledFact>, MemoryError> {
        let now = Utc::now();
        let ref_time = query.as_of.unwrap_or(now);
        let limit = query.limit.clamp(1, 50);

        let tokens = text::query_tokens(&query.query);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let conn = self.lock_conn();
        let scope = Scope {
            ts: ref_time.to_rfc3339(),
            bot: query.bot_id.map(|u| u.to_string()),
        };

        // Step 1: lexical relevance. Coverage = share of query words a fact matches
        // (word, stem or prefix = 1.0, substring only = SUBSTRING_WEIGHT); BM25 over all
        // terms catches strong partial matches. The higher of both wins.
        let mut relevance: HashMap<Uuid, f64> = HashMap::new();
        let mut coverage: HashMap<Uuid, f64> = HashMap::new();
        for token in &tokens {
            let mut hits: HashMap<Uuid, f64> = HashMap::new();
            for id in search_ids(&conn, &token.fts_expr(), &scope)? {
                hits.insert(id, 1.0);
            }
            if token.allows_substring() {
                for id in trigram_ids(&conn, &token.word, &scope)? {
                    hits.entry(id).or_insert(SUBSTRING_WEIGHT);
                }
            }
            for (id, weight) in hits {
                *coverage.entry(id).or_insert(0.0) += weight;
            }
        }
        let token_count = tokens.len() as f64;
        for (id, covered) in coverage {
            relevance.insert(id, covered / token_count);
        }
        let all_terms = tokens
            .iter()
            .map(text::QueryToken::fts_expr)
            .collect::<Vec<_>>()
            .join(" OR ");
        for (id, bm25) in bm25_ids(&conn, &all_terms, &scope)? {
            // SQLite bm25() returns negative scores (more negative = better match).
            let normalized = 1.0 - (-(-bm25).max(0.0) / 4.0).exp();
            let entry = relevance.entry(id).or_insert(0.0);
            if normalized > *entry {
                *entry = normalized;
            }
        }

        // Step 2: optional semantic relevance from stored embeddings.
        if let Some(embedding) = embedding {
            for (id, similarity) in semantic_scores(&conn, embedding, &scope)? {
                let lexical = relevance.get(&id).copied().unwrap_or(0.0);
                let blended = 1.0 - (1.0 - lexical) * (1.0 - SEMANTIC_WEIGHT * similarity);
                relevance.insert(id, blended);
            }
        }

        // Step 3: score direct matches with ACT-R activation + epistemic governance.
        let candidate_ids: Vec<Uuid> = relevance.keys().copied().collect();
        let candidates = load_facts(&conn, &candidate_ids)?;
        let histories = batch_load_access_history(&conn, &candidate_ids);
        let mut scored: HashMap<Uuid, RecalledFact> = HashMap::new();
        let mut seed_entities: HashSet<String> = HashSet::new();
        for (fid, lex_score) in &relevance {
            let Some(fact) = candidates.get(fid) else {
                continue;
            };
            let activation = activation_from_history(fact, histories.get(fid), ref_time);
            let act_norm = act_r_activation_weight(activation);
            let epistemic_boost = match fact.epistemic {
                EpistemicState::Confirmed => 0.25,
                EpistemicState::Inferred => 0.0,
            };
            let total = lex_score * act_norm + epistemic_boost;
            if total >= MIN_RECALL_SCORE {
                seed_entities.insert(text::fold_key(&fact.subject));
                seed_entities.insert(text::fold_key(&fact.object));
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

        // Step 4: 1-hop entity spreading activation over currently valid neighbors
        // (indexed lookup on the folded subject/object keys).
        if !seed_entities.is_empty() {
            let seeds: Vec<String> = seed_entities.into_iter().collect();
            let neighbors: Vec<MemoryFact> = neighbor_facts(&conn, &seeds, &scope)?
                .into_iter()
                .filter(|f| !scored.contains_key(&f.id))
                .collect();
            let neighbor_ids: Vec<Uuid> = neighbors.iter().map(|f| f.id).collect();
            let neighbor_histories = batch_load_access_history(&conn, &neighbor_ids);
            for fact in neighbors {
                let activation =
                    activation_from_history(&fact, neighbor_histories.get(&fact.id), ref_time);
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
                            fact,
                            score: spread_score,
                            activation,
                            hop_distance: 1,
                        },
                    );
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

        // Step 5: ACT-R usage reinforcement on actually recalled facts (live recall only).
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
        // Confirming (memory review "Keep") is a use of the fact: without an access row the
        // fact stayed "stale" and came back in every review.
        conn.execute(
            "INSERT INTO memory_access_log (fact_id, accessed_at) VALUES (?1, ?2)",
            params![fact_id.to_string(), Utc::now().to_rfc3339()],
        )?;
        get_fact_inner(&conn, fact_id)
    }

    /// Non-destructively invalidates an active fact (`valid_until = now`). It stays
    /// searchable for `as_of` recall only. Preserves the original `valid_until` if the
    /// fact was already invalidated.
    pub fn invalidate(
        &self,
        fact_id: Uuid,
        reason: Option<&str>,
    ) -> Result<MemoryFact, MemoryError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE memory_facts
             SET valid_until = COALESCE(valid_until, ?1),
                 invalidation_reason = COALESCE(invalidation_reason, ?2)
             WHERE id = ?3",
            params![now, reason.unwrap_or("invalidated"), fact_id.to_string()],
        )?;
        if affected == 0 {
            return Err(MemoryError::NotFound(fact_id));
        }
        get_fact_inner(&conn, fact_id)
    }

    /// Permanently deletes a fact together with its whole supersession history (every
    /// fact it superseded or was superseded by, transitively): rows, search indexes,
    /// access log and embeddings. FTS segments are rewritten and the WAL is truncated so
    /// the text does not linger on disk. Returns the deleted ids (requested id first).
    pub fn forget_hard(&self, fact_id: Uuid) -> Result<Vec<Uuid>, MemoryError> {
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        get_fact_inner(&tx, fact_id)?;

        let mut chain: Vec<Uuid> = vec![fact_id];
        let mut seen: HashSet<Uuid> = HashSet::from([fact_id]);
        let mut cursor = 0;
        while cursor < chain.len() {
            let id = chain[cursor].to_string();
            cursor += 1;
            let mut linked: Vec<String> = Vec::new();
            let successor: Option<String> = tx
                .query_row(
                    "SELECT superseded_by FROM memory_facts WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            linked.extend(successor);
            let mut stmt = tx.prepare("SELECT id FROM memory_facts WHERE superseded_by = ?1")?;
            for row in stmt.query_map(params![id], |r| r.get::<_, String>(0))? {
                linked.push(row?);
            }
            for raw in linked {
                if let Ok(uuid) = Uuid::parse_str(&raw)
                    && seen.insert(uuid)
                {
                    chain.push(uuid);
                }
            }
        }

        for id in &chain {
            let id_str = id.to_string();
            let doc_id: Option<i64> = tx
                .query_row(
                    "SELECT doc_id FROM memory_facts WHERE id = ?1",
                    params![id_str],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if let Some(doc_id) = doc_id {
                unindex_fact(&tx, doc_id)?;
            }
            tx.execute(
                "DELETE FROM memory_embeddings WHERE fact_id = ?1",
                params![id_str],
            )?;
            tx.execute(
                "DELETE FROM memory_access_log WHERE fact_id = ?1",
                params![id_str],
            )?;
            tx.execute("DELETE FROM memory_facts WHERE id = ?1", params![id_str])?;
        }
        tx.commit()?;

        // Merge FTS segments so deleted terms are physically dropped, then fold the WAL
        // back into the (secure_delete) main file and truncate it.
        conn.execute_batch(
            "INSERT INTO memory_search(memory_search) VALUES ('optimize');
             INSERT INTO memory_trigram(memory_trigram) VALUES ('optimize');",
        )?;
        let _: rusqlite::Result<(i64, i64, i64)> =
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            });
        Ok(chain)
    }

    /// Returns the full bi-temporal evolution timeline for a subject (and optional predicate).
    pub fn history(
        &self,
        subject: &str,
        predicate: Option<&str>,
    ) -> Result<Vec<MemoryFact>, MemoryError> {
        let conn = self.lock_conn();
        let subject_key = text::fold_key(subject);
        let mut facts = Vec::new();
        if let Some(pred) = predicate {
            let mut stmt = conn.prepare(&format!(
                "SELECT {FACT_COLUMNS} FROM memory_facts
                 WHERE subject_key = ?1 AND predicate_key = ?2
                 ORDER BY valid_from ASC, observed_at ASC"
            ))?;
            let rows = stmt.query_map(params![subject_key, predicate_key(pred)], row_to_fact)?;
            for r in rows {
                facts.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(&format!(
                "SELECT {FACT_COLUMNS} FROM memory_facts
                 WHERE subject_key = ?1
                 ORDER BY valid_from ASC, observed_at ASC"
            ))?;
            let rows = stmt.query_map(params![subject_key], row_to_fact)?;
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
        let mut stmt = conn.prepare(&format!(
            "SELECT {FACT_COLUMNS} FROM memory_facts
             WHERE (bot_id IS NULL OR bot_id = ?1)
               AND valid_until IS NULL
             ORDER BY base_salience DESC, access_count DESC, observed_at DESC
             LIMIT ?2"
        ))?;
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
        let lim = i64::from(limit.clamp(1, 200));
        self.select_facts(bot_id, include_invalidated, "observed_at DESC", Some(lim))
    }

    /// Every fact visible to `bot_id` (`None` = all scopes), grouped by subject and
    /// predicate in timeline order: the input of `hespa memory export`.
    pub fn export_facts(
        &self,
        bot_id: Option<Uuid>,
        include_invalidated: bool,
    ) -> Result<Vec<MemoryFact>, MemoryError> {
        self.select_facts(
            bot_id,
            include_invalidated,
            "subject_key ASC, predicate_key ASC, valid_from ASC, observed_at ASC",
            None,
        )
    }

    fn select_facts(
        &self,
        bot_id: Option<Uuid>,
        include_invalidated: bool,
        order_by: &str,
        limit: Option<i64>,
    ) -> Result<Vec<MemoryFact>, MemoryError> {
        let conn = self.lock_conn();
        let validity = if include_invalidated {
            ""
        } else {
            "AND valid_until IS NULL"
        };
        let sql = format!(
            "SELECT {FACT_COLUMNS} FROM memory_facts
             WHERE (?1 IS NULL OR bot_id IS NULL OR bot_id = ?1) {validity}
             ORDER BY {order_by} LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![bot_id.map(|u| u.to_string()), limit.unwrap_or(-1)],
            row_to_fact,
        )?;
        let mut facts = Vec::new();
        for r in rows {
            facts.push(r?);
        }
        Ok(facts)
    }

    pub fn stats(&self) -> Result<MemoryStats, MemoryError> {
        let conn = self.lock_conn();
        let (active_facts, invalidated_facts, confirmed_facts, inferred_facts, compacted): (
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = conn.query_row(
            "SELECT
                 COALESCE(SUM(CASE WHEN valid_until IS NULL THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN valid_until IS NOT NULL THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN valid_until IS NULL AND epistemic = 'confirmed' THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN valid_until IS NULL AND epistemic = 'inferred' THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(compacted_accesses), 0)
             FROM memory_facts",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
        let log_rows: i64 =
            conn.query_row("SELECT COUNT(*) FROM memory_access_log", [], |r| r.get(0))?;
        let as_u64 = |v: i64| u64::try_from(v.max(0)).unwrap_or(0);

        Ok(MemoryStats {
            active_facts: as_u64(active_facts),
            invalidated_facts: as_u64(invalidated_facts),
            confirmed_facts: as_u64(confirmed_facts),
            inferred_facts: as_u64(inferred_facts),
            total_recalls: as_u64(log_rows.saturating_add(compacted)),
            access_log_rows: as_u64(log_rows),
            embeddings: None,
        })
    }

    /// Bounds the access log: per fact, only the `keep_per_fact` most recent accesses stay
    /// as rows; older ones are folded into `compacted_accesses` + `first_access_at`, from
    /// which recall reconstructs their ACT-R contribution with Petrov's (2006) closed-form
    /// approximation of base-level learning.
    pub fn compact_access_log(
        &self,
        keep_per_fact: usize,
    ) -> Result<MemoryCompaction, MemoryError> {
        let keep = i64::try_from(keep_per_fact.max(1)).unwrap_or(i64::MAX);
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS memory_compaction_drop (id INTEGER PRIMARY KEY);
             DELETE FROM memory_compaction_drop;",
        )?;
        tx.execute(
            "INSERT INTO memory_compaction_drop (id)
             SELECT id FROM (
                 SELECT id, ROW_NUMBER() OVER (
                     PARTITION BY fact_id ORDER BY accessed_at DESC, id DESC
                 ) AS rn
                 FROM memory_access_log
             ) WHERE rn > ?1",
            params![keep],
        )?;
        let facts_compacted = tx.execute(
            "UPDATE memory_facts
             SET compacted_accesses = compacted_accesses + agg.n,
                 first_access_at = CASE
                     WHEN first_access_at IS NULL OR agg.first < first_access_at THEN agg.first
                     ELSE first_access_at
                 END
             FROM (
                 SELECT l.fact_id AS fact_id, COUNT(*) AS n, MIN(l.accessed_at) AS first
                 FROM memory_access_log l
                 JOIN memory_compaction_drop d ON d.id = l.id
                 GROUP BY l.fact_id
             ) AS agg
             WHERE memory_facts.id = agg.fact_id",
            [],
        )?;
        let rows_removed = tx.execute(
            "DELETE FROM memory_access_log WHERE id IN (SELECT id FROM memory_compaction_drop)",
            [],
        )?;
        tx.execute_batch("DELETE FROM memory_compaction_drop;")?;
        tx.commit()?;
        Ok(MemoryCompaction {
            facts_compacted: u64::try_from(facts_compacted).unwrap_or(0),
            rows_removed: u64::try_from(rows_removed).unwrap_or(0),
        })
    }

    /// Flags current facts that deserve a human look: contradictions (same subject and
    /// single-valued predicate with different objects across scopes, or opposite
    /// predicates such as `likes`/`dislikes`), low-confidence inferences that were never
    /// confirmed or recalled within a week, and facts not recalled for
    /// `stale_after_days`. Each fact is reported once (in that priority) and every
    /// category is capped at `max_per_reason` items.
    pub fn review(
        &self,
        bot_id: Option<Uuid>,
        now: DateTime<Utc>,
        stale_after_days: u32,
        max_per_reason: usize,
    ) -> Result<MemoryReviewReport, MemoryError> {
        let facts = self.select_facts(bot_id, false, "observed_at ASC", None)?;
        let conn = self.lock_conn();
        let mut cardinalities: HashMap<String, Cardinality> = HashMap::new();
        for fact in &facts {
            let key = predicate_key(&fact.predicate);
            if let std::collections::hash_map::Entry::Vacant(slot) = cardinalities.entry(key) {
                slot.insert(resolve_cardinality(&conn, &fact.predicate)?);
            }
        }
        let last_access = last_access_by_fact(&conn)?;
        drop(conn);
        Ok(review::build_report(
            &facts,
            &cardinalities,
            &last_access,
            now,
            stale_after_days,
            max_per_reason,
        ))
    }

    /// Current facts without a vector for `model` (newest first), with the text to embed.
    pub fn pending_embeddings(
        &self,
        model: &str,
        limit: usize,
    ) -> Result<Vec<(Uuid, String)>, MemoryError> {
        let conn = self.lock_conn();
        let lim = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
        let mut stmt = conn.prepare(
            "SELECT f.id, f.subject, f.predicate, f.object
             FROM memory_facts f
             LEFT JOIN memory_embeddings e ON e.fact_id = f.id AND e.model = ?1
             WHERE f.valid_until IS NULL AND e.fact_id IS NULL
             ORDER BY f.observed_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![model, lim], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, subject, predicate, object) = row?;
            if let Ok(uuid) = Uuid::parse_str(&id) {
                out.push((uuid, embedding_text(&subject, &predicate, &object)));
            }
        }
        Ok(out)
    }

    /// Stores vectors for `model` (replacing vectors of another model). Facts deleted in
    /// the meantime are skipped.
    pub fn store_embeddings(
        &self,
        model: &str,
        vectors: &[(Uuid, Vec<f32>)],
    ) -> Result<usize, MemoryError> {
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let now = Utc::now().to_rfc3339();
        let mut stored = 0;
        for (id, vector) in vectors {
            if vector.is_empty() {
                continue;
            }
            stored += tx.execute(
                "INSERT OR REPLACE INTO memory_embeddings (fact_id, model, dims, vector, created_at)
                 SELECT ?1, ?2, ?3, ?4, ?5
                 WHERE EXISTS (SELECT 1 FROM memory_facts WHERE id = ?1)",
                params![
                    id.to_string(),
                    model,
                    i64::try_from(vector.len()).unwrap_or(0),
                    vector::encode(vector),
                    now
                ],
            )?;
        }
        tx.commit()?;
        Ok(stored)
    }

    /// `(embedded, pending)` current facts for `model`.
    pub fn embedding_counts(&self, model: &str) -> Result<(u64, u64), MemoryError> {
        let conn = self.lock_conn();
        let (embedded, total): (i64, i64) = conn.query_row(
            "SELECT
                 COALESCE(SUM(CASE WHEN e.fact_id IS NOT NULL THEN 1 ELSE 0 END), 0),
                 COUNT(*)
             FROM memory_facts f
             LEFT JOIN memory_embeddings e ON e.fact_id = f.id AND e.model = ?1
             WHERE f.valid_until IS NULL",
            params![model],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let embedded = u64::try_from(embedded.max(0)).unwrap_or(0);
        let total = u64::try_from(total.max(0)).unwrap_or(0);
        Ok((embedded, total.saturating_sub(embedded)))
    }

    fn lock_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        match self.conn.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

/// Text sent to the embeddings endpoint for a fact (`user prefers editor neovim`).
pub fn embedding_text(subject: &str, predicate: &str, object: &str) -> String {
    format!("{subject} {} {object}", predicate.replace('_', " "))
}

/// Folded predicate key (`Prefers-Editor` → `prefers_editor`).
fn predicate_key(predicate: &str) -> String {
    normalize_predicate(&text::fold(predicate))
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

/// Petrov's (2006) approximation of `sum(t_j^-d)` over `count` accesses spread evenly
/// between the ages `t_k` (most recent of them) and `t_n` (first access).
pub fn compacted_activation_sum(count: u64, t_k: f64, t_n: f64) -> f64 {
    if count == 0 {
        return 0.0;
    }
    let n = count as f64;
    let t_n = t_n.max(1.0);
    let t_k = t_k.clamp(1.0, t_n);
    let d = ACT_R_DECAY;
    if t_n - t_k < 1.0 {
        return n * t_n.powf(-d);
    }
    n * (t_n.powf(1.0 - d) - t_k.powf(1.0 - d)) / ((1.0 - d) * (t_n - t_k))
}

/// Access history of one fact: recent log rows plus the compacted summary.
#[derive(Debug, Default)]
struct AccessHistory {
    recent: Vec<DateTime<Utc>>,
    compacted: u64,
    first_access: Option<DateTime<Utc>>,
}

fn batch_load_access_history(conn: &Connection, fact_ids: &[Uuid]) -> HashMap<Uuid, AccessHistory> {
    let mut map: HashMap<Uuid, AccessHistory> = HashMap::new();
    for chunk in fact_ids.chunks(400) {
        let placeholders = placeholders(chunk.len(), 1);
        let id_strings: Vec<String> = chunk.iter().map(Uuid::to_string).collect();
        let logs_sql = format!(
            "SELECT fact_id, accessed_at FROM memory_access_log WHERE fact_id IN ({placeholders})"
        );
        if let Ok(mut stmt) = conn.prepare(&logs_sql)
            && let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(id_strings.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
        {
            for (fid_str, ts_str) in rows.flatten() {
                if let (Ok(fid), Ok(dt)) = (
                    Uuid::parse_str(&fid_str),
                    DateTime::parse_from_rfc3339(&ts_str),
                ) {
                    map.entry(fid)
                        .or_default()
                        .recent
                        .push(dt.with_timezone(&Utc));
                }
            }
        }
        let summary_sql = format!(
            "SELECT id, compacted_accesses, first_access_at FROM memory_facts
             WHERE compacted_accesses > 0 AND id IN ({placeholders})"
        );
        if let Ok(mut stmt) = conn.prepare(&summary_sql)
            && let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(id_strings.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
        {
            for (fid_str, compacted, first) in rows.flatten() {
                if let Ok(fid) = Uuid::parse_str(&fid_str) {
                    let entry = map.entry(fid).or_default();
                    entry.compacted = u64::try_from(compacted.max(0)).unwrap_or(0);
                    entry.first_access = first.as_deref().map(parse_ts);
                }
            }
        }
    }
    map
}

fn activation_from_history(
    fact: &MemoryFact,
    history: Option<&AccessHistory>,
    ref_time: DateTime<Utc>,
) -> f64 {
    let age_of = |dt: DateTime<Utc>| (ref_time - dt).num_seconds().max(1) as f64;
    let mut ages: Vec<f64> = Vec::new();
    let mut tail = 0.0;
    if let Some(history) = history {
        ages.extend(history.recent.iter().map(|dt| age_of(*dt)));
        if history.compacted > 0 {
            let t_n = history
                .first_access
                .map_or_else(|| age_of(fact.observed_at), age_of);
            let t_k = ages.iter().copied().fold(1.0_f64, f64::max);
            tail = compacted_activation_sum(history.compacted, t_k, t_n);
        }
    }
    if ages.is_empty() && tail == 0.0 {
        ages.push(age_of(fact.observed_at));
    }
    let sum: f64 = ages.iter().map(|a| a.powf(-ACT_R_DECAY)).sum::<f64>() + tail;
    sum.max(1e-9).ln() + fact.base_salience
}

fn act_r_activation_weight(activation: f64) -> f64 {
    sigmoid((activation + 4.5) / 2.0)
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

/// Weight of a query word that only matches as a substring (trigram), e.g. `maschine`
/// inside `Kaffeemaschine`.
const SUBSTRING_WEIGHT: f64 = 0.6;

/// Upper bound on index hits fetched per query word.
const CANDIDATES_PER_TOKEN: i64 = 256;

/// Upper bound on 1-hop neighbors considered for spreading activation.
const NEIGHBOR_LIMIT: i64 = 256;

/// Weight of semantic similarity in hybrid ranking (`1 - (1-lex)(1-w*sim)`).
const SEMANTIC_WEIGHT: f64 = 0.85;

/// Cosine similarity mapped to `0` (cosine ≤ floor) … `1` (cosine = 1).
const SEMANTIC_COSINE_FLOOR: f64 = 0.3;

/// Normalized similarity a fact needs to become a semantic candidate.
const SEMANTIC_MIN_SIMILARITY: f64 = 0.2;

/// Semantic candidates kept per recall.
const SEMANTIC_CANDIDATES: usize = 32;

/// Point in time and scope of a recall, bound as `?1` (timestamp) and `?2` (bot id).
struct Scope {
    ts: String,
    bot: Option<String>,
}

/// SQL predicate over `f` for facts valid at `?1` and visible to bot `?2`.
const SCOPE_SQL: &str = "f.valid_from <= ?1
    AND (f.valid_until IS NULL OR f.valid_until > ?1)
    AND (?2 IS NULL OR f.bot_id IS NULL OR f.bot_id = ?2)";

fn collect_ids(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<Uuid>, MemoryError> {
    let rows = stmt.query_map(params, |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        if let Ok(id) = Uuid::parse_str(&row?) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Facts in scope whose stemmed terms match `expr` (FTS5 `memory_search`).
fn search_ids(conn: &Connection, expr: &str, scope: &Scope) -> Result<Vec<Uuid>, MemoryError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT f.id FROM memory_search s JOIN memory_facts f ON f.doc_id = s.rowid
         WHERE memory_search MATCH ?3 AND {SCOPE_SQL}
         LIMIT ?4"
    ))?;
    collect_ids(
        &mut stmt,
        params![scope.ts, scope.bot, expr, CANDIDATES_PER_TOKEN],
    )
}

/// Facts in scope containing `word` as a substring (FTS5 trigram `memory_trigram`).
fn trigram_ids(conn: &Connection, word: &str, scope: &Scope) -> Result<Vec<Uuid>, MemoryError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT f.id FROM memory_trigram t JOIN memory_facts f ON f.doc_id = t.rowid
         WHERE memory_trigram MATCH ?3 AND {SCOPE_SQL}
         LIMIT ?4"
    ))?;
    collect_ids(
        &mut stmt,
        params![
            scope.ts,
            scope.bot,
            format!("\"{}\"", word.replace('"', "")),
            CANDIDATES_PER_TOKEN
        ],
    )
}

/// Best BM25 matches in scope for the OR of every query term.
fn bm25_ids(conn: &Connection, expr: &str, scope: &Scope) -> Result<Vec<(Uuid, f64)>, MemoryError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT f.id, bm25(memory_search) AS rank
         FROM memory_search s JOIN memory_facts f ON f.doc_id = s.rowid
         WHERE memory_search MATCH ?3 AND {SCOPE_SQL}
         ORDER BY rank ASC
         LIMIT 64"
    ))?;
    let rows = stmt.query_map(params![scope.ts, scope.bot, expr], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, rank) = row?;
        if let Ok(id) = Uuid::parse_str(&id) {
            out.push((id, rank));
        }
    }
    Ok(out)
}

/// Normalized cosine similarity of every embedded fact in scope (top candidates only).
fn semantic_scores(
    conn: &Connection,
    embedding: &QueryEmbedding,
    scope: &Scope,
) -> Result<Vec<(Uuid, f64)>, MemoryError> {
    if embedding.vector.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT f.id, e.vector FROM memory_embeddings e
         JOIN memory_facts f ON f.id = e.fact_id
         WHERE e.model = ?3 AND {SCOPE_SQL}"
    ))?;
    let rows = stmt.query_map(params![scope.ts, scope.bot, embedding.model], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
    })?;
    let mut out: Vec<(Uuid, f64)> = Vec::new();
    for row in rows {
        let (id, blob) = row?;
        let (Ok(id), Some(vec)) = (Uuid::parse_str(&id), vector::decode(&blob)) else {
            continue;
        };
        let Some(cosine) = vector::cosine(&embedding.vector, &vec) else {
            continue;
        };
        let similarity =
            ((cosine - SEMANTIC_COSINE_FLOOR) / (1.0 - SEMANTIC_COSINE_FLOOR)).clamp(0.0, 1.0);
        if similarity >= SEMANTIC_MIN_SIMILARITY {
            out.push((id, similarity));
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(SEMANTIC_CANDIDATES);
    Ok(out)
}

/// Facts in scope whose subject or object key equals one of `keys`.
fn neighbor_facts(
    conn: &Connection,
    keys: &[String],
    scope: &Scope,
) -> Result<Vec<MemoryFact>, MemoryError> {
    let mut out: Vec<MemoryFact> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for chunk in keys.chunks(200) {
        let list = placeholders(chunk.len(), 3);
        let sql = format!(
            "SELECT {FACT_COLUMNS_F} FROM memory_facts f
             WHERE (f.subject_key IN ({list}) OR f.object_key IN ({list})) AND {SCOPE_SQL}
             LIMIT {NEIGHBOR_LIMIT}"
        );
        let mut values: Vec<Option<String>> = vec![Some(scope.ts.clone()), scope.bot.clone()];
        values.extend(chunk.iter().cloned().map(Some));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), row_to_fact)?;
        for row in rows {
            let fact = row?;
            if seen.insert(fact.id) {
                out.push(fact);
            }
        }
    }
    Ok(out)
}

/// Loads facts by id (chunked `IN` lookups on the primary key).
fn load_facts(conn: &Connection, ids: &[Uuid]) -> Result<HashMap<Uuid, MemoryFact>, MemoryError> {
    let mut out = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(400) {
        let sql = format!(
            "SELECT {FACT_COLUMNS} FROM memory_facts WHERE id IN ({})",
            placeholders(chunk.len(), 1)
        );
        let id_strings: Vec<String> = chunk.iter().map(Uuid::to_string).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(id_strings.iter()), row_to_fact)?;
        for row in rows {
            let fact = row?;
            out.insert(fact.id, fact);
        }
    }
    Ok(out)
}

/// Most recent access (log row, compacted first access, or observation) per fact.
fn last_access_by_fact(conn: &Connection) -> Result<HashMap<Uuid, DateTime<Utc>>, MemoryError> {
    let mut out = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT f.id, COALESCE(MAX(l.accessed_at), f.first_access_at, f.observed_at)
         FROM memory_facts f
         LEFT JOIN memory_access_log l ON l.fact_id = f.id
         WHERE f.valid_until IS NULL
         GROUP BY f.id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (id, ts) = row?;
        if let Ok(id) = Uuid::parse_str(&id) {
            out.insert(id, parse_ts(&ts));
        }
    }
    Ok(out)
}

/// `?{start}, ?{start+1}, …` for `n` positional parameters.
fn placeholders(n: usize, start: usize) -> String {
    (start..start + n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Next free search-index document id (`memory_facts.doc_id`, also the FTS rowid).
fn next_doc_id(conn: &Connection) -> Result<i64, MemoryError> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(doc_id), 0) + 1 FROM memory_facts",
        [],
        |r| r.get(0),
    )?)
}

/// Writes the stemmed-term and trigram index rows of one fact.
fn index_fact(
    conn: &Connection,
    doc_id: i64,
    subject: &str,
    predicate: &str,
    object: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO memory_search (rowid, terms) VALUES (?1, ?2)",
        params![doc_id, text::fact_terms(subject, predicate, object)],
    )?;
    conn.execute(
        "INSERT INTO memory_trigram (rowid, body) VALUES (?1, ?2)",
        params![doc_id, text::fact_body(subject, predicate, object)],
    )?;
    Ok(())
}

fn unindex_fact(conn: &Connection, doc_id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM memory_search WHERE rowid = ?1",
        params![doc_id],
    )?;
    conn.execute(
        "DELETE FROM memory_trigram WHERE rowid = ?1",
        params![doc_id],
    )?;
    Ok(())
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

/// Version 3: Unicode-folded keys, stemmed-term + trigram FTS5 indexes over every fact
/// (current and historical), compacted access-log summaries and optional embeddings.
const MEMORY_SCHEMA_V3: &str = "
    ALTER TABLE memory_facts ADD COLUMN doc_id INTEGER;
    ALTER TABLE memory_facts ADD COLUMN subject_key TEXT NOT NULL DEFAULT '';
    ALTER TABLE memory_facts ADD COLUMN predicate_key TEXT NOT NULL DEFAULT '';
    ALTER TABLE memory_facts ADD COLUMN object_key TEXT NOT NULL DEFAULT '';
    ALTER TABLE memory_facts ADD COLUMN compacted_accesses INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE memory_facts ADD COLUMN first_access_at TEXT;

    DROP INDEX IF EXISTS idx_mem_subj_pred;
    DROP TABLE IF EXISTS memory_facts_fts;

    CREATE VIRTUAL TABLE memory_search USING fts5(
        terms,
        tokenize = 'unicode61 remove_diacritics 0'
    );
    CREATE VIRTUAL TABLE memory_trigram USING fts5(
        body,
        tokenize = 'trigram'
    );

    CREATE TABLE memory_embeddings (
        fact_id TEXT PRIMARY KEY REFERENCES memory_facts(id) ON DELETE CASCADE,
        model TEXT NOT NULL,
        dims INTEGER NOT NULL,
        vector BLOB NOT NULL,
        created_at TEXT NOT NULL
    );
";

const MEMORY_SCHEMA_V3_INDEXES: &str = "
    CREATE UNIQUE INDEX idx_mem_doc ON memory_facts(doc_id);
    CREATE INDEX idx_mem_keys ON memory_facts(subject_key, predicate_key);
    CREATE INDEX idx_mem_object_key ON memory_facts(object_key);
    CREATE INDEX idx_mem_superseded ON memory_facts(superseded_by);
";

/// Adds the v3 columns and indexes, then backfills keys and search rows in Rust
/// (Unicode folding and stemming are not available in SQL).
fn migrate_v3(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MEMORY_SCHEMA_V3)?;
    let rows: Vec<(String, String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, subject, predicate, object FROM memory_facts
             ORDER BY observed_at ASC, id ASC",
        )?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        mapped.collect::<rusqlite::Result<_>>()?
    };
    for (doc_id, (id, subject, predicate, object)) in (1_i64..).zip(rows) {
        conn.execute(
            "UPDATE memory_facts
             SET doc_id = ?1, subject_key = ?2, predicate_key = ?3, object_key = ?4
             WHERE id = ?5",
            params![
                doc_id,
                text::fold_key(&subject),
                predicate_key(&predicate),
                text::fold_key(&object),
                id
            ],
        )?;
        index_fact(conn, doc_id, &subject, &predicate, &object)?;
    }
    conn.execute_batch(MEMORY_SCHEMA_V3_INDEXES)
}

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
    if version < 3 {
        apply_step_with(conn, 3, migrate_v3)?;
    }
    Ok(())
}

/// Applies one migration step atomically together with its `user_version` bump.
fn apply_step(conn: &Connection, version: i64, sql: &str) -> Result<(), MemoryError> {
    apply_step_with(conn, version, |c| c.execute_batch(sql))
}

/// Like [`apply_step`] for steps that need Rust code (backfills).
fn apply_step_with(
    conn: &Connection,
    version: i64,
    step: impl FnOnce(&Connection) -> rusqlite::Result<()>,
) -> Result<(), MemoryError> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|source| MemoryError::Migration { version, source })?;
    let result = step(conn)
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

/// Columns read by [`row_to_fact`].
const FACT_COLUMNS: &str = "id, bot_id, subject, predicate, object, valid_from, valid_until, \
    observed_at, source_session_id, source_seq, epistemic, base_salience, access_count, \
    superseded_by, invalidation_reason";

/// [`FACT_COLUMNS`] qualified with the `f` alias.
const FACT_COLUMNS_F: &str = "f.id, f.bot_id, f.subject, f.predicate, f.object, f.valid_from, \
    f.valid_until, f.observed_at, f.source_session_id, f.source_seq, f.epistemic, \
    f.base_salience, f.access_count, f.superseded_by, f.invalidation_reason";

/// Active facts of exactly one scope (`bot_id`, or global when `None`) with the given
/// folded subject and predicate keys. Scoped bot writes never touch global facts or
/// other bots' private facts, and global writes never touch bot-scoped facts.
fn find_active_by_subject_predicate(
    conn: &Connection,
    bot_id: Option<&str>,
    subject_key: &str,
    predicate_key: &str,
) -> Result<Vec<MemoryFact>, MemoryError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {FACT_COLUMNS} FROM memory_facts
         WHERE bot_id IS ?1
           AND subject_key = ?2 AND predicate_key = ?3
           AND valid_until IS NULL"
    ))?;
    let rows = stmt.query_map(params![bot_id, subject_key, predicate_key], row_to_fact)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

fn get_fact_inner(conn: &Connection, fact_id: Uuid) -> Result<MemoryFact, MemoryError> {
    conn.query_row(
        &format!("SELECT {FACT_COLUMNS} FROM memory_facts WHERE id = ?1"),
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
mod quality_tests;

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
    fn word_boundary_matching_and_validity_filtering_on_invalidation() {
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

        // Invalidated facts stay indexed for `as_of` recall but are filtered from live recall.
        let before = Utc::now();
        std::thread::sleep(std::time::Duration::from_millis(5));
        mem.invalidate(redis_fact.fact.id, Some("migrated"))
            .unwrap();
        let live = mem
            .recall(&RecallQuery {
                query: "redis".to_owned(),
                bot_id: None,
                as_of: None,
                limit: 5,
            })
            .unwrap();
        assert!(
            live.is_empty(),
            "invalidated fact must not be recalled live"
        );
        let historical = mem
            .recall(&RecallQuery {
                query: "redis".to_owned(),
                bot_id: None,
                as_of: Some(before),
                limit: 5,
            })
            .unwrap();
        assert_eq!(
            historical.len(),
            1,
            "as_of recall finds the invalidated fact"
        );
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
