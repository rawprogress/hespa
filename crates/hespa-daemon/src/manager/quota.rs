//! Per-engine usage limits: observing engine reports, on-demand refresh, persistence
//! and the scheduler guardrail.

use hespa_proto::{EngineQuota, RateLimitStatus};

use super::*;
use crate::engine_quota::{
    AUTO_REFRESH_AFTER_SECS, ENGINE_ORDER, apply_read, apply_read_error, finalize, merge_stream,
};

impl SessionManager {
    /// Merges a rate-limit report from a turn of `bot_id` into its engine's snapshot.
    pub(crate) async fn observe_rate_limit(&self, bot_id: Uuid, info: &RateLimitStatus) {
        let Ok(bot) = self.store.get_bot(bot_id) else {
            return;
        };
        let now = Utc::now().timestamp();
        let merged = {
            let mut book = self.engine_quotas.write().await;
            let existing = book.get(&bot.engine).cloned();
            let merged = merge_stream(existing, bot.engine, info, now);
            if let Some(q) = &merged {
                book.insert(bot.engine, q.clone());
            }
            merged
        };
        if let Some(q) = merged {
            self.persist_engine_quota(&q);
        }
    }

    fn persist_engine_quota(&self, quota: &EngineQuota) {
        if let Err(err) = self.store.upsert_engine_quota(quota) {
            warn!(error = %err, engine = quota.engine.as_str(), "failed storing engine quota");
        }
    }

    /// Stores `quota` as the latest snapshot of its engine (demo seeding, tests).
    pub async fn set_engine_quota(&self, quota: EngineQuota) {
        self.persist_engine_quota(&quota);
        self.engine_quotas.write().await.insert(quota.engine, quota);
    }

    /// Fetches fresh limits from every engine that offers an official read call.
    pub async fn refresh_engine_quotas(&self) {
        let Ok(_running) = self.quota_refresh_lock.try_lock() else {
            // Another client started a refresh: its result is what this one wants too.
            drop(self.quota_refresh_lock.lock().await);
            return;
        };
        let engines: Vec<EngineKind> = ENGINE_ORDER
            .into_iter()
            .filter(|e| self.engine_factory.can_read_quota(*e))
            .collect();
        futures_util::future::join_all(engines.into_iter().map(|e| self.refresh_engine_quota(e)))
            .await;
    }

    async fn refresh_engine_quota(&self, engine: EngineKind) {
        if let Ok(mut attempts) = self.quota_refresh_attempts.lock() {
            attempts.insert(engine, Utc::now().timestamp());
        }
        let result = self.engine_factory.read_quota(engine).await;
        let now = Utc::now().timestamp();
        let updated = {
            let mut book = self.engine_quotas.write().await;
            let existing = book.get(&engine).cloned();
            let quota = match result {
                Ok(Some(reading)) => apply_read(existing.as_ref(), reading, now),
                Ok(None) => return,
                Err(err) => {
                    debug!(engine = engine.as_str(), error = %err, "engine quota read failed");
                    apply_read_error(existing, engine, err.to_string())
                }
            };
            book.insert(engine, quota.clone());
            quota
        };
        self.persist_engine_quota(&updated);
    }

    /// After a turn of `bot_id`: refreshes its engine's snapshot in the background when
    /// the engine has a read call and neither a value nor a refresh attempt is recent.
    pub(crate) fn maybe_refresh_quota_after_turn(self: &Arc<Self>, bot_id: Uuid) {
        let Ok(bot) = self.store.get_bot(bot_id) else {
            return;
        };
        let engine = bot.engine;
        if !self.engine_factory.can_read_quota(engine) {
            return;
        }
        let now = Utc::now().timestamp();
        let recent = move |t: i64| now.saturating_sub(t) < AUTO_REFRESH_AFTER_SECS;
        {
            let Ok(mut attempts) = self.quota_refresh_attempts.lock() else {
                return;
            };
            if attempts.get(&engine).is_some_and(|t| recent(*t)) {
                return;
            }
            // Claim the slot now so concurrent turns start one refresh.
            attempts.insert(engine, now);
        }
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            let fresh = mgr
                .engine_quotas
                .read()
                .await
                .get(&engine)
                .and_then(|q| q.windows.iter().map(|w| w.observed_at).max())
                .is_some_and(recent);
            if !fresh {
                mgr.refresh_engine_quota(engine).await;
            }
        });
    }

    /// Usage limits of every installed engine (and of engines with a stored snapshot),
    /// in [`ENGINE_ORDER`], with derived status and staleness.
    pub async fn engine_quotas(&self) -> Vec<EngineQuota> {
        let throttle = *self.quota_throttle_pct.read().await;
        let available: HashSet<EngineKind> = self
            .engines
            .read()
            .await
            .iter()
            .filter(|e| e.available)
            .map(|e| e.engine)
            .collect();
        let book = self.engine_quotas.read().await.clone();
        let now = Utc::now().timestamp();
        ENGINE_ORDER
            .into_iter()
            .filter(|e| available.contains(e) || book.contains_key(e))
            .map(|engine| {
                let quota = book.get(&engine).cloned().unwrap_or_else(|| EngineQuota {
                    engine,
                    ..EngineQuota::default()
                });
                finalize(
                    quota,
                    now,
                    throttle,
                    self.engine_factory.can_read_quota(engine),
                )
            })
            .collect()
    }

    /// Highest current window use (percent) of `engine`, if any is known.
    pub async fn engine_quota_pct(&self, engine: EngineKind) -> Option<f64> {
        let quota = self.engine_quotas.read().await.get(&engine).cloned()?;
        let throttle = *self.quota_throttle_pct.read().await;
        finalize(quota, Utc::now().timestamp(), throttle, false).max_used_pct()
    }

    /// Scheduler guardrail: whether the engine `bot_id` runs on is at or above
    /// `quota_throttle_pct`. Engines without a known current value never throttle.
    pub async fn is_quota_throttled_for_bot(&self, bot_id: Uuid) -> bool {
        let Ok(bot) = self.store.get_bot(bot_id) else {
            return false;
        };
        let Some(pct) = self.engine_quota_pct(bot.engine).await else {
            return false;
        };
        pct >= *self.quota_throttle_pct.read().await
    }
}
