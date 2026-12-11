use super::*;

impl SessionManager {
    /// Applies `[knowledge] vault_path` (`None` disables the vault).
    pub fn set_knowledge_vault(&self, raw: Option<&str>) {
        let path = crate::knowledge::resolve_vault_path(raw);
        if let Some(p) = &path
            && !p.is_dir()
        {
            warn!(path = %p.display(), "knowledge vault_path is not a directory; vault disabled until it exists");
        }
        match self.knowledge_vault.write() {
            Ok(mut guard) => *guard = path,
            Err(poisoned) => *poisoned.into_inner() = path,
        }
    }

    /// Applies `[knowledge] vault_untrusted_access`.
    pub fn set_knowledge_vault_untrusted_access(&self, allowed: bool) {
        self.knowledge_vault_untrusted
            .store(allowed, Ordering::SeqCst);
    }

    /// The vault as seen by a caller: `None` for untrusted (tainted) callers unless
    /// `vault_untrusted_access` is on.
    pub(super) fn knowledge_vault_for(&self, untrusted: bool) -> Option<std::path::PathBuf> {
        if untrusted && !self.knowledge_vault_untrusted.load(Ordering::SeqCst) {
            return None;
        }
        self.knowledge_vault()
    }

    /// The configured vault folder, if it exists.
    pub fn knowledge_vault(&self) -> Option<std::path::PathBuf> {
        let guard = match self.knowledge_vault.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.clone().filter(|p| p.is_dir())
    }

    /// Curated documents, then the vault's notes (vault entries carry no content).
    pub fn list_knowledge(&self) -> Result<Vec<KnowledgeDoc>, ManagerError> {
        self.list_knowledge_for(false)
    }

    /// [`Self::list_knowledge`] for a caller that may be untrusted (MCP sessions).
    pub fn list_knowledge_for(&self, untrusted: bool) -> Result<Vec<KnowledgeDoc>, ManagerError> {
        let mut docs = crate::knowledge::list_docs(self.store.data_dir())?;
        if let Some(vault) = self.knowledge_vault_for(untrusted) {
            docs.extend(crate::knowledge::list_vault_docs(&vault));
        }
        Ok(docs)
    }

    pub fn search_knowledge(&self, query: &str) -> Result<Vec<KnowledgeHit>, ManagerError> {
        self.search_knowledge_for(query, false)
    }

    /// [`Self::search_knowledge`] for a caller that may be untrusted (MCP sessions).
    pub fn search_knowledge_for(
        &self,
        query: &str,
        untrusted: bool,
    ) -> Result<Vec<KnowledgeHit>, ManagerError> {
        let vault = self.knowledge_vault_for(untrusted);
        Ok(crate::knowledge::search_all(
            self.store.data_dir(),
            vault.as_deref(),
            query,
        )?)
    }

    /// Full text of a curated document or a `vault:<path>` note.
    pub fn read_knowledge(&self, name: &str) -> Result<KnowledgeDoc, ManagerError> {
        self.read_knowledge_for(name, false)
    }

    /// [`Self::read_knowledge`] for a caller that may be untrusted (MCP sessions):
    /// vault notes are refused unless `vault_untrusted_access` is on.
    pub fn read_knowledge_for(
        &self,
        name: &str,
        untrusted: bool,
    ) -> Result<KnowledgeDoc, ManagerError> {
        let is_vault = name
            .trim()
            .trim_start_matches('/')
            .starts_with(hespa_proto::KNOWLEDGE_VAULT_PREFIX);
        let vault = self.knowledge_vault_for(untrusted);
        if is_vault && untrusted && vault.is_none() && self.knowledge_vault().is_some() {
            return Err(ManagerError::Knowledge(
                "vault notes are not available to sessions that handled untrusted content \
                 (`[knowledge] vault_untrusted_access = true` allows it)"
                    .to_owned(),
            ));
        }
        crate::knowledge::read_doc(self.store.data_dir(), vault.as_deref(), name)
            .map_err(ManagerError::Knowledge)
    }

    /// Creates a shared knowledge document; an existing one is only replaced with
    /// `overwrite`.
    pub fn save_knowledge(
        &self,
        name: &str,
        content: &str,
        overwrite: bool,
    ) -> Result<KnowledgeDoc, ManagerError> {
        crate::knowledge::save_doc(self.store.data_dir(), name, content, overwrite)
            .map_err(ManagerError::Knowledge)
    }

    /// Deletes a shared knowledge document (never a vault note).
    pub fn delete_knowledge(&self, name: &str) -> Result<String, ManagerError> {
        crate::knowledge::delete_doc(self.store.data_dir(), name).map_err(ManagerError::Knowledge)
    }

    // =========================================================================
    // Bi-Temporal ACT-R Cognitive Memory (`hespa-memory`)
    // =========================================================================

    pub(crate) fn memory_store(&self) -> Result<&Arc<MemoryStore>, ManagerError> {
        self.memory
            .as_ref()
            .ok_or_else(|| ManagerError::Memory("cognitive memory store is unavailable".to_owned()))
    }

    pub fn list_memory(
        &self,
        bot_id: Option<Uuid>,
        include_invalidated: bool,
        limit: u32,
    ) -> Result<(Vec<MemoryFact>, MemoryStats), ManagerError> {
        let mem = self.memory_store()?;
        let facts = mem.list_facts(bot_id, include_invalidated, limit)?;
        let stats = self.memory_stats()?;
        Ok((facts, stats))
    }

    pub fn recall_memory(
        &self,
        query: &str,
        bot_id: Option<Uuid>,
        as_of: Option<DateTime<Utc>>,
        limit: u32,
    ) -> Result<Vec<RecalledFact>, ManagerError> {
        let mem = self.memory_store()?;
        Ok(mem.recall(&RecallQuery {
            query: query.to_owned(),
            bot_id,
            as_of,
            limit: usize::try_from(limit).unwrap_or(10),
        })?)
    }

    pub fn remember_memory(
        &self,
        spec: &RememberFactSpec,
    ) -> Result<RememberOutcome, ManagerError> {
        self.remember_memory_with_cardinality(spec, None)
    }

    /// Like [`Self::remember_memory`]; an explicit `cardinality` is persisted for the
    /// predicate (see [`hespa_memory::Cardinality`]).
    pub fn remember_memory_with_cardinality(
        &self,
        spec: &RememberFactSpec,
        cardinality: Option<hespa_memory::Cardinality>,
    ) -> Result<RememberOutcome, ManagerError> {
        let mem = self.memory_store()?;
        let outcome = mem.remember_with_cardinality(spec, cardinality)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::MemoryUpdated(outcome.fact.clone()));
        if !outcome.deduplicated {
            self.memory_runtime.wake_worker();
        }
        let superseded_note = if outcome.superseded_ids.is_empty() {
            String::new()
        } else {
            format!(" (superseded {})", outcome.superseded_ids.len())
        };
        self.record_audit(
            spec.bot_id,
            spec.source_session_id,
            "memory_write",
            &format!(
                "remembered ({}, {}, {}) id={}{}",
                outcome.fact.subject,
                outcome.fact.predicate,
                outcome.fact.object,
                outcome.fact.id,
                superseded_note
            ),
        );
        self.fire_hook_event(
            HookEvent::MemoryWrite,
            spec.bot_id,
            spec.source_session_id,
            serde_json::json!({
                "fact_id": outcome.fact.id,
                "subject": outcome.fact.subject,
                "predicate": outcome.fact.predicate,
                "object": outcome.fact.object,
                "deduplicated": outcome.deduplicated,
            }),
        );
        Ok(outcome)
    }

    pub fn confirm_memory(&self, fact_id: Uuid) -> Result<MemoryFact, ManagerError> {
        let mem = self.memory_store()?;
        let fact = mem.confirm(fact_id)?;
        let _ = self.tx.send(DaemonBroadcast::MemoryUpdated(fact.clone()));
        Ok(fact)
    }

    pub fn get_memory_fact(&self, fact_id: Uuid) -> Result<MemoryFact, ManagerError> {
        let mem = self.memory_store()?;
        Ok(mem.get_fact(fact_id)?)
    }

    pub fn invalidate_memory(
        &self,
        fact_id: Uuid,
        reason: Option<&str>,
    ) -> Result<MemoryFact, ManagerError> {
        let mem = self.memory_store()?;
        let fact = mem.invalidate(fact_id, reason)?;
        let _ = self.tx.send(DaemonBroadcast::MemoryUpdated(fact.clone()));
        self.record_audit(
            fact.bot_id,
            fact.source_session_id,
            "memory_invalidate",
            &format!(
                "invalidated fact {} ({} {} {}): {}",
                fact.id,
                fact.subject,
                fact.predicate,
                fact.object,
                reason.unwrap_or("invalidated")
            ),
        );
        Ok(fact)
    }

    pub fn memory_history(
        &self,
        subject: &str,
        predicate: Option<&str>,
    ) -> Result<Vec<MemoryFact>, ManagerError> {
        let mem = self.memory_store()?;
        Ok(mem.history(subject, predicate)?)
    }

    // =========================================================================
    // War-Rooms (Multi-Bot Shared Rooms)
    // =========================================================================
}
