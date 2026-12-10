//! Cognitive memory maintenance on the daemon side: hybrid recall with optional
//! embeddings, export, permanent deletion, review digests and access-log compaction.
//!
//! Embeddings are strictly opt-in (`[memory.embeddings] enabled = true`). The daemon
//! then *pulls* vectors from the configured OpenAI-compatible `/v1/embeddings` endpoint
//! for fact texts and recall queries; nothing else leaves the machine, and recall falls
//! back to lexical ranking whenever the endpoint is slow or unreachable.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use hespa_memory::{QueryEmbedding, RecallQuery};
use hespa_proto::{
    Job, JobRun, JobRunOutcome, MemoryCompaction, MemoryConfig, MemoryEmbeddingStatus,
    MemoryEmbeddingsConfig, MemoryExport, MemoryExportFormat, MemoryFact, MemoryReviewReport,
    MemoryStats, RecalledFact,
};
use serde::Deserialize;
use tokio::sync::Notify;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::manager::{DaemonBroadcast, JobOutputCtx, ManagerError, SessionManager};

/// Accesses kept per fact in `memory_access_log`; older ones are compacted.
pub const ACCESS_LOG_KEEP_PER_FACT: usize = 16;

/// Items per category in a memory review.
const REVIEW_MAX_PER_REASON: usize = 25;

/// How often the access log is compacted.
const COMPACTION_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Delay before the first maintenance pass after startup.
const STARTUP_DELAY: Duration = Duration::from_secs(30);

/// Worker tick while idle (embedding backfill retries, compaction schedule).
const WORKER_TICK: Duration = Duration::from_secs(60);

/// Upper bound on the time a recall waits for its query embedding.
const QUERY_EMBEDDING_TIMEOUT: Duration = Duration::from_secs(5);

/// Runtime state of memory maintenance (config, embedding status, worker wake-up).
#[derive(Debug, Default)]
pub struct MemoryRuntime {
    config: std::sync::RwLock<MemoryConfig>,
    api_key: std::sync::RwLock<Option<String>>,
    last_error: std::sync::RwLock<Option<String>>,
    wake: Notify,
}

impl MemoryRuntime {
    fn config(&self) -> MemoryConfig {
        self.config
            .read()
            .map(|c| c.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    fn api_key(&self) -> Option<String> {
        self.api_key
            .read()
            .map(|k| k.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    fn set_last_error(&self, error: Option<String>) {
        match self.last_error.write() {
            Ok(mut guard) => *guard = error,
            Err(poisoned) => *poisoned.into_inner() = error,
        }
    }

    /// Wakes the background worker (new facts, config changes).
    pub(crate) fn wake_worker(&self) {
        self.wake.notify_one();
    }

    fn last_error(&self) -> Option<String> {
        self.last_error
            .read()
            .map(|e| e.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }
}

#[derive(Debug, Deserialize)]
struct EmbeddingsResponse {
    data: Vec<EmbeddingDatum>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingDatum {
    embedding: Vec<f32>,
    #[serde(default)]
    index: Option<usize>,
}

/// `<base_url>/embeddings` unless `base_url` already names the endpoint.
pub fn embeddings_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/embeddings") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/embeddings")
    }
}

impl SessionManager {
    /// Applies `[memory]` from `config.toml`; `api_key` is the resolved
    /// `[memory.embeddings] api_key_env` value.
    pub fn set_memory_config(&self, config: MemoryConfig, api_key: Option<String>) {
        let runtime = &self.memory_runtime;
        match runtime.config.write() {
            Ok(mut guard) => *guard = config,
            Err(poisoned) => *poisoned.into_inner() = config,
        }
        match runtime.api_key.write() {
            Ok(mut guard) => *guard = api_key,
            Err(poisoned) => *poisoned.into_inner() = api_key,
        }
        runtime.set_last_error(None);
        runtime.wake.notify_one();
    }

    /// Current `[memory]` settings.
    pub fn memory_config(&self) -> MemoryConfig {
        self.memory_runtime.config()
    }

    /// Memory stats including the embedding index state.
    pub fn memory_stats(&self) -> Result<MemoryStats, ManagerError> {
        let mem = self.memory_store()?;
        let mut stats = mem.stats()?;
        let cfg = self.memory_runtime.config().embeddings;
        let mut status = MemoryEmbeddingStatus {
            enabled: cfg.is_active(),
            model: (!cfg.model.trim().is_empty()).then(|| cfg.model.trim().to_owned()),
            embedded_facts: 0,
            pending_facts: 0,
            last_error: self.memory_runtime.last_error(),
        };
        if status.enabled {
            let (embedded, pending) = mem.embedding_counts(cfg.model.trim())?;
            status.embedded_facts = embedded;
            status.pending_facts = pending;
        }
        stats.embeddings = Some(status);
        Ok(stats)
    }

    /// Recall with hybrid (lexical + semantic) ranking when embeddings are enabled.
    pub async fn recall_memory_hybrid(
        &self,
        query: &str,
        bot_id: Option<Uuid>,
        as_of: Option<DateTime<Utc>>,
        limit: u32,
    ) -> Result<Vec<RecalledFact>, ManagerError> {
        let cfg = self.memory_runtime.config().embeddings;
        let embedding = if cfg.is_active() && !query.trim().is_empty() {
            let timeout = Duration::from_secs(cfg.timeout_secs.max(1)).min(QUERY_EMBEDDING_TIMEOUT);
            match self
                .fetch_embeddings(&cfg, &[query.to_owned()], timeout)
                .await
            {
                Ok(mut vectors) => vectors.pop().map(|vector| QueryEmbedding {
                    model: cfg.model.trim().to_owned(),
                    vector,
                }),
                Err(err) => {
                    debug!(error = %err, "query embedding failed; recalling lexically");
                    self.memory_runtime.set_last_error(Some(err));
                    None
                }
            }
        } else {
            None
        };
        let mem = self.memory_store()?;
        Ok(mem.recall_hybrid(
            &RecallQuery {
                query: query.to_owned(),
                bot_id,
                as_of,
                limit: usize::try_from(limit).unwrap_or(10),
            },
            embedding.as_ref(),
        )?)
    }

    /// Renders every fact visible to `bot_id` (`None` = all scopes) as JSON or Markdown.
    pub fn export_memory(
        &self,
        bot_id: Option<Uuid>,
        include_invalidated: bool,
        format: MemoryExportFormat,
    ) -> Result<MemoryExport, ManagerError> {
        let mem = self.memory_store()?;
        let facts = mem.export_facts(bot_id, include_invalidated)?;
        let bot_names: HashMap<Uuid, String> = self
            .store
            .list_bots()
            .map(|bots| bots.into_iter().map(|b| (b.id, b.name)).collect())
            .unwrap_or_default();
        Ok(hespa_memory::export::render(
            &facts,
            format,
            Utc::now(),
            &bot_names,
        ))
    }

    /// Permanently deletes a fact and its supersession history, redacts audit entries
    /// that quote it, and tells every client. Requires an explicit `confirm`.
    pub fn forget_memory_hard(
        &self,
        fact_id: Uuid,
        confirm: bool,
    ) -> Result<Vec<Uuid>, ManagerError> {
        if !confirm {
            return Err(ManagerError::Memory(
                "permanent deletion needs explicit confirmation (`confirm: true`)".to_owned(),
            ));
        }
        let mem = self.memory_store()?;
        let chain: Vec<MemoryFact> = {
            let first = mem.get_fact(fact_id)?;
            let mut history = mem.history(&first.subject, Some(&first.predicate))?;
            if !history.iter().any(|f| f.id == first.id) {
                history.push(first);
            }
            history
        };
        let deleted = mem.forget_hard(fact_id)?;

        // Audit rows quote fact ids (`memory_invalidate`) and triples (`memory_write`).
        let mut needles: Vec<String> = deleted.iter().map(Uuid::to_string).collect();
        needles.extend(
            chain
                .iter()
                .filter(|f| deleted.contains(&f.id))
                .map(|f| format!("({}, {}, {})", f.subject, f.predicate, f.object)),
        );
        let redacted = self
            .store
            .redact_audit(
                &["memory_write", "memory_invalidate"],
                &needles,
                "[redacted: memory fact permanently forgotten]",
            )
            .unwrap_or_else(|err| {
                warn!(error = %err, "failed redacting audit entries of a forgotten fact");
                0
            });
        let _ = self
            .tx
            .send(DaemonBroadcast::MemoryForgotten(deleted.clone()));
        self.record_audit(
            None,
            None,
            "memory_forget",
            &format!(
                "permanently forgot {} fact(s) incl. history ({redacted} audit entries redacted)",
                deleted.len()
            ),
        );
        Ok(deleted)
    }

    /// Runs the memory review with the configured stale threshold.
    pub fn review_memory(&self, bot_id: Option<Uuid>) -> Result<MemoryReviewReport, ManagerError> {
        let mem = self.memory_store()?;
        let stale_after_days = self.memory_runtime.config().stale_after_days;
        Ok(mem.review(bot_id, Utc::now(), stale_after_days, REVIEW_MAX_PER_REASON)?)
    }

    /// Bounds the access log now (also runs daily in the background).
    pub fn compact_memory(&self) -> Result<MemoryCompaction, ManagerError> {
        let mem = self.memory_store()?;
        Ok(mem.compact_access_log(ACCESS_LOG_KEEP_PER_FACT)?)
    }

    /// `memory_review` routine: posts the digest when anything needs a look.
    pub(crate) fn run_memory_review_job(
        &self,
        job: &Job,
        trigger: &str,
    ) -> Result<JobRun, ManagerError> {
        let run = self.start_job_run(job, trigger, None)?;
        let started = Instant::now();
        let (outcome, summary) = match self.review_memory(None) {
            Ok(report) if report.is_empty() => (JobRunOutcome::NothingToDo, report.summary_line()),
            Ok(report) => (JobRunOutcome::Succeeded, report.to_markdown()),
            Err(err) => (JobRunOutcome::Failed, err.to_string()),
        };
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let finished = self.finish_job_run(run.id, outcome, None, &summary, duration_ms)?;
        self.deliver_job_run_output(&JobOutputCtx::for_job(job, None), outcome, &summary);
        self.record_audit(
            Some(job.bot_id),
            None,
            "job_fired",
            &format!("routine `{}` (memory_review)", job.name),
        );
        Ok(finished)
    }

    /// POSTs `inputs` to the embeddings endpoint and returns one vector per input.
    async fn fetch_embeddings(
        &self,
        cfg: &MemoryEmbeddingsConfig,
        inputs: &[String],
        timeout: Duration,
    ) -> Result<Vec<Vec<f32>>, String> {
        let url = embeddings_url(&cfg.base_url);
        let mut request = self
            .http_client
            .post(&url)
            .timeout(timeout)
            .json(&serde_json::json!({ "model": cfg.model.trim(), "input": inputs }));
        if let Some(key) = self
            .memory_runtime
            .api_key()
            .filter(|k| !k.trim().is_empty())
        {
            request = request.bearer_auth(key.trim());
        }
        let response = request
            .send()
            .await
            .map_err(|e| format!("embeddings request to {url} failed: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("embeddings endpoint {url} answered HTTP {status}"));
        }
        let mut body: EmbeddingsResponse = response
            .json()
            .await
            .map_err(|e| format!("embeddings endpoint {url} sent an unexpected body: {e}"))?;
        if body.data.len() != inputs.len() {
            return Err(format!(
                "embeddings endpoint {url} returned {} vectors for {} inputs",
                body.data.len(),
                inputs.len()
            ));
        }
        body.data.sort_by_key(|d| d.index.unwrap_or(usize::MAX));
        Ok(body.data.into_iter().map(|d| d.embedding).collect())
    }

    /// Embeds up to one batch of facts that lack a vector. Returns how many were stored.
    pub(crate) async fn backfill_embeddings_once(&self) -> Result<usize, String> {
        let cfg = self.memory_runtime.config().embeddings;
        if !cfg.is_active() {
            return Ok(0);
        }
        let mem = self.memory_store().map_err(|e| e.to_string())?;
        let model = cfg.model.trim().to_owned();
        let batch = usize::try_from(cfg.batch_size.clamp(1, 256)).unwrap_or(32);
        let pending = mem
            .pending_embeddings(&model, batch)
            .map_err(|e| e.to_string())?;
        if pending.is_empty() {
            return Ok(0);
        }
        let inputs: Vec<String> = pending.iter().map(|(_, text)| text.clone()).collect();
        let vectors = self
            .fetch_embeddings(&cfg, &inputs, Duration::from_secs(cfg.timeout_secs.max(1)))
            .await?;
        let pairs: Vec<(Uuid, Vec<f32>)> =
            pending.into_iter().map(|(id, _)| id).zip(vectors).collect();
        mem.store_embeddings(&model, &pairs)
            .map_err(|e| e.to_string())
    }
}

/// Background worker: daily access-log compaction and embedding backfill. Woken early
/// by new facts and config changes.
pub fn spawn_memory_worker(manager: Weak<SessionManager>) {
    tokio::spawn(async move {
        tokio::time::sleep(STARTUP_DELAY).await;
        let mut last_compaction: Option<Instant> = None;
        loop {
            let Some(mgr) = manager.upgrade() else {
                break;
            };
            if last_compaction.is_none_or(|at| at.elapsed() >= COMPACTION_INTERVAL) {
                match mgr.compact_memory() {
                    Ok(report) if report.rows_removed > 0 => debug!(
                        facts = report.facts_compacted,
                        rows = report.rows_removed,
                        "compacted memory access log"
                    ),
                    Ok(_) => {}
                    Err(err) => warn!(error = %err, "memory access-log compaction failed"),
                }
                last_compaction = Some(Instant::now());
            }
            // Drain the embedding backlog batch by batch; stop on the first error.
            loop {
                match mgr.backfill_embeddings_once().await {
                    Ok(0) => break,
                    Ok(_) => {
                        mgr.memory_runtime.set_last_error(None);
                        tokio::task::yield_now().await;
                    }
                    Err(err) => {
                        debug!(error = %err, "memory embedding backfill failed");
                        mgr.memory_runtime.set_last_error(Some(err));
                        break;
                    }
                }
            }
            let runtime = Arc::clone(&mgr.memory_runtime);
            drop(mgr);
            tokio::select! {
                () = runtime.wake.notified() => {}
                () = tokio::time::sleep(WORKER_TICK) => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeddings_url_appends_the_endpoint_once() {
        assert_eq!(
            embeddings_url("http://127.0.0.1:11434/v1/"),
            "http://127.0.0.1:11434/v1/embeddings"
        );
        assert_eq!(
            embeddings_url("https://api.example.com/v1/embeddings"),
            "https://api.example.com/v1/embeddings"
        );
    }
}
