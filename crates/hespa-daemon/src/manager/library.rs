use super::*;

use std::path::Path;

use chrono::Utc;
use serde_json::Value;
use tracing::warn;
use uuid::Uuid;

use crate::db::DbError;
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

impl SessionManager {
    pub fn list_library(&self) -> Result<Vec<LibraryItem>, ManagerError> {
        Ok(self.store.list_library()?)
    }

    /// Curated catalog and onboarding gallery with availability on this host.
    pub fn catalog_snapshot(
        &self,
    ) -> Result<
        (
            Vec<hespa_proto::CatalogEntry>,
            Vec<hespa_proto::GalleryEntry>,
        ),
        ManagerError,
    > {
        let items = self.store.list_library()?;
        Ok(crate::library::catalog_snapshot(&items))
    }

    /// Adds the curated catalog recipe `recipe_id` to the library. Idempotent: an existing
    /// item named like the recipe id is kept as is.
    pub fn add_catalog_recipe(&self, recipe_id: &str) -> Result<(), ManagerError> {
        let recipe = hespa_proto::find_catalog_recipe(recipe_id).ok_or_else(|| {
            ManagerError::Db(DbError::InvalidInput(format!(
                "unknown catalog recipe `{recipe_id}` (see `hespa library catalog`)"
            )))
        })?;
        let items = self.store.list_library()?;
        if items
            .iter()
            .any(|i| i.name.eq_ignore_ascii_case(&recipe.id))
        {
            return Ok(());
        }
        self.create_library_item(&CreateLibraryItemSpec {
            kind: recipe.kind,
            name: recipe.id.clone(),
            description: recipe.description.clone(),
            content: recipe.content.clone(),
        })?;
        Ok(())
    }

    pub fn create_library_item(
        &self,
        spec: &CreateLibraryItemSpec,
    ) -> Result<LibraryItem, ManagerError> {
        let item = self.store.create_library_item(spec)?;
        let meta = crate::library::default_meta_for_item(&item);
        let _ = self.store.upsert_library_item_meta(&meta);
        if let Ok(all_meta) = self.list_library_meta() {
            let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta));
        }
        Ok(item)
    }

    pub fn delete_library_item(&self, item_id: Uuid) -> Result<(), ManagerError> {
        let affected_bots = self.store.list_bots_with_library_item(item_id)?;
        self.store.delete_library_item(item_id)?;
        for bot_id in affected_bots {
            if let Err(err) = self.sync_bot_workspace_library(bot_id) {
                warn!(%bot_id, error = %err, "failed resyncing bot library after item delete");
            }
        }
        if let Ok(all_meta) = self.list_library_meta() {
            let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta));
        }
        Ok(())
    }

    pub fn assign_library_item(
        &self,
        bot_id: Uuid,
        item_id: Uuid,
        assigned: bool,
    ) -> Result<Vec<Uuid>, ManagerError> {
        self.store.assign_library_item(bot_id, item_id, assigned)?;
        if assigned {
            let _ = self.store.record_library_item_use(item_id);
        }
        self.sync_bot_workspace_library(bot_id)?;
        if assigned && let Ok(all_meta) = self.list_library_meta() {
            let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta));
        }
        Ok(self.store.list_bot_library_ids(bot_id)?)
    }

    /// The bot's assigned library MCP servers handed to engines at spawn. A store error
    /// only drops the library servers (logged); the engine still starts.
    pub(super) fn bot_library_mcp_servers(
        &self,
        bot_id: Uuid,
    ) -> std::collections::BTreeMap<String, Value> {
        let items = match self.store.list_bot_library_items(bot_id) {
            Ok(items) => items,
            Err(err) => {
                warn!(%bot_id, error = %err, "failed reading library MCP servers for engine spawn");
                return Default::default();
            }
        };
        let meta_map = self.store.list_library_item_meta_rows().unwrap_or_default();
        crate::library::library_mcp_servers(&items, &meta_map)
    }

    pub fn list_bot_library(&self, bot_id: Uuid) -> Result<Vec<Uuid>, ManagerError> {
        Ok(self.store.list_bot_library_ids(bot_id)?)
    }

    pub(crate) fn sync_bot_workspace_library(&self, bot_id: Uuid) -> Result<(), ManagerError> {
        let bot = self.store.get_bot(bot_id)?;
        let items = self.store.list_bot_library_items(bot_id)?;
        let meta_map = self.store.list_library_item_meta_rows()?;
        crate::library::sync_bot_library_for_engine(
            Path::new(&bot.workspace_path),
            bot.engine,
            &items,
            &meta_map,
        )?;
        Ok(())
    }
}

impl SessionManager {
    /// Computes live `LibraryItemMeta` (with up-to-date `eligible` & `missing_requirements`)
    /// for every item in the central Library.
    pub fn list_library_meta(&self) -> Result<Vec<hespa_proto::LibraryItemMeta>, ManagerError> {
        let items = self.store.list_library()?;
        let stored_map = self.store.list_library_item_meta_rows()?;
        let mut out = Vec::with_capacity(items.len());
        for item in &items {
            out.push(crate::library::resolve_live_meta(
                item,
                stored_map.get(&item.id),
            ));
        }
        Ok(out)
    }

    /// Installs a portable `agentskills.io` `SKILL.md` from a validated HTTPS URL or Git repository,
    /// persisting both `LibraryItem` and `LibraryItemMeta`.
    pub async fn install_library_skill(
        &self,
        source_url: &str,
        pinned_sha: Option<&str>,
    ) -> Result<(hespa_proto::LibraryItem, Vec<hespa_proto::LibraryItemMeta>), ManagerError> {
        let fetched = crate::library::fetch_remote_skill(source_url, pinned_sha)
            .await
            .map_err(|msg| ManagerError::Db(DbError::InvalidInput(msg)))?;

        let spec = hespa_proto::CreateLibraryItemSpec {
            kind: hespa_proto::LibraryItemKind::Skill,
            name: fetched.name,
            description: fetched.description,
            content: fetched.content,
        };
        let item = self.store.create_library_item(&spec)?;
        let mut meta = hespa_proto::LibraryItemMeta {
            item_id: item.id,
            source_url: Some(fetched.source_url),
            pinned_sha: fetched.resolved_sha.or_else(|| {
                pinned_sha
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            }),
            requires_bins: fetched.frontmatter.requires_bins,
            requires_env: fetched.frontmatter.requires_env,
            requires_os: fetched.frontmatter.requires_os,
            pinned: false,
            archived: false,
            use_count: 0,
            last_used_at: None,
            eligible: true,
            missing_requirements: Vec::new(),
        };
        crate::library::evaluate_skill_eligibility(&mut meta);
        self.store.upsert_library_item_meta(&meta)?;

        let all_meta = self.list_library_meta()?;
        let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta.clone()));
        self.record_audit(
            None,
            None,
            "skill_install",
            &format!(
                "installed library skill `{}` from {}",
                item.name, source_url
            ),
        );
        Ok((item, all_meta))
    }

    /// Updates `pinned` / `archived` curation flags on a Library item and resyncs affected bots.
    pub fn curate_library_item(
        &self,
        item_id: Uuid,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> Result<Vec<hespa_proto::LibraryItemMeta>, ManagerError> {
        let _ = self.store.curate_library_item(item_id, pinned, archived)?;
        let affected_bots = self.store.list_bots_with_library_item(item_id)?;
        for bot_id in affected_bots {
            if let Err(err) = self.sync_bot_workspace_library(bot_id) {
                warn!(%bot_id, error = %err, "failed resyncing bot library after curation");
            }
        }
        let all_meta = self.list_library_meta()?;
        let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta.clone()));
        Ok(all_meta)
    }

    /// Proposes an agent-authored skill as `archived = true` in Library + Inbox (`Postfach`)
    /// so a human operator reviews and unarchives it before any bot workspace activates it.
    pub fn propose_library_skill(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        name: &str,
        description: &str,
        content: &str,
    ) -> Result<(hespa_proto::LibraryItem, hespa_proto::PostfachItem), ManagerError> {
        let spec = hespa_proto::CreateLibraryItemSpec {
            kind: hespa_proto::LibraryItemKind::Skill,
            name: name.to_owned(),
            description: description.to_owned(),
            content: content.to_owned(),
        };
        let item = self.store.create_library_item(&spec)?;
        let mut meta = crate::library::default_meta_for_item(&item);
        meta.archived = true;
        self.store.upsert_library_item_meta(&meta)?;

        let bot_name = self
            .store
            .get_bot(bot_id)
            .map(|b| b.name)
            .unwrap_or_else(|_| bot_id.to_string());
        let summary = format!(
            "Bot `{bot_name}` proposed skill `{}` (id={}). Stored archived for safety — \
             review and unarchive in Library to activate.\n\n{}",
            item.name,
            item.id,
            if item.description.is_empty() {
                "(no description)"
            } else {
                item.description.as_str()
            }
        );
        let postfach = self.add_postfach(
            bot_id,
            session_id,
            &format!("Skill proposal: {}", item.name),
            &summary,
        )?;
        if let Ok(all_meta) = self.list_library_meta() {
            let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta));
        }
        self.record_audit(
            Some(bot_id),
            session_id,
            "skill_propose",
            &format!("bot `{bot_name}` proposed archived skill `{}`", item.name),
        );
        Ok((item, postfach))
    }

    /// Marks unused non-pinned skills older than 30 days as archived and resyncs affected bots.
    pub fn curate_stale_skills(&self) -> Result<Vec<Uuid>, ManagerError> {
        let archived = self.store.curate_stale_skills(Utc::now(), 30)?;
        for &item_id in &archived {
            if let Ok(bots) = self.store.list_bots_with_library_item(item_id) {
                for bot_id in bots {
                    let _ = self.sync_bot_workspace_library(bot_id);
                }
            }
        }
        if !archived.is_empty()
            && let Ok(all_meta) = self.list_library_meta()
        {
            let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta));
        }
        Ok(archived)
    }
}
