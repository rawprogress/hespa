//! Persistence for Hespa v0.4.0 upgrades (schema v9):
//! - Per-host mesh Bearer auth token env var (`hosts.auth_token_env`)
//! - Per-bot container sandbox config (`bots.sandbox_mode`, `sandbox_image`, `sandbox_network_none`)
//! - Per-job 64 KiB persistent scratchpad (`jobs.scratch`)
//! - Kanban remote CI completion contracts (`kanban_tasks.completion_contract`)
//! - Portable `agentskills.io` library metadata & curation (`library_item_meta`)
//! - Channel DM pairing codes with 1-hour TTL & rate limiting (`channel_pairing_codes`)

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use hespa_proto::{
    BotSandboxConfig, ChannelKind, ChannelPairingCode, LibraryItemMeta, SandboxMode,
};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, JOB_SCRATCH_MAX_BYTES, Store, parse_opt_rfc3339, parse_rfc3339_or_now};

/// 31 unambiguous uppercase alphanumeric characters (excludes `0`, `O`, `1`, `I`, `L`).
const PAIRING_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

const PAIRING_CODE_LEN: usize = 8;
const PAIRING_TTL_HOURS: i64 = 1;
const MAX_ACTIVE_CODES_PER_USER: i64 = 3;
const MAX_TOTAL_ACTIVE_CODES: i64 = 50;

/// Validates a GitHub `OWNER/REPO` string for Kanban CI completion contracts.
pub fn validate_owner_repo(raw: &str) -> Result<String, DbError> {
    let trimmed = raw.trim();
    let Some((owner, repo)) = trimmed.split_once('/') else {
        return Err(DbError::InvalidInput(format!(
            "completion_contract `{trimmed}` must be formatted as `OWNER/REPO`"
        )));
    };
    if owner.is_empty()
        || repo.is_empty()
        || repo.contains('/')
        || !is_valid_gh_segment(owner)
        || !is_valid_gh_segment(repo)
    {
        return Err(DbError::InvalidInput(format!(
            "completion_contract `{trimmed}` contains invalid GitHub OWNER/REPO characters"
        )));
    }
    Ok(format!("{owner}/{repo}"))
}

fn is_valid_gh_segment(seg: &str) -> bool {
    !seg.is_empty()
        && !seg.starts_with('.')
        && !seg.contains("..")
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Generates an 8-character unambiguous uppercase pairing code from CSPRNG bytes
/// using rejection sampling so every symbol in `PAIRING_ALPHABET` is uniformly distributed.
pub fn generate_pairing_code() -> String {
    let limit = (256 / PAIRING_ALPHABET.len()) * PAIRING_ALPHABET.len();
    let mut out = String::with_capacity(PAIRING_CODE_LEN);
    while out.len() < PAIRING_CODE_LEN {
        let bytes = Uuid::new_v4();
        for &b in bytes.as_bytes() {
            if usize::from(b) < limit {
                let idx = usize::from(b) % PAIRING_ALPHABET.len();
                out.push(char::from(PAIRING_ALPHABET[idx]));
                if out.len() == PAIRING_CODE_LEN {
                    break;
                }
            }
        }
    }
    out
}

impl Store {
    // =========================================================================
    // Remote Host Mesh Auth (`hosts.auth_token_env`)
    // =========================================================================

    pub fn set_host_auth(
        &self,
        host_id: Uuid,
        auth_token_env: Option<&str>,
    ) -> Result<Option<String>, DbError> {
        let cleaned = auth_token_env
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(ref env_name) = cleaned
            && !env_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(DbError::InvalidInput(format!(
                "invalid environment variable name `{env_name}`"
            )));
        }

        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE hosts SET auth_token_env = ?1 WHERE id = ?2",
            params![cleaned, host_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::HostNotFound(host_id));
        }
        Ok(cleaned)
    }

    pub fn get_host_auth_env(&self, host_id: Uuid) -> Result<Option<String>, DbError> {
        let conn = self.lock_conn();
        let row: Option<Option<String>> = conn
            .query_row(
                "SELECT auth_token_env FROM hosts WHERE id = ?1",
                params![host_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        match row {
            Some(val) => Ok(val.filter(|s| !s.trim().is_empty())),
            None => Err(DbError::HostNotFound(host_id)),
        }
    }

    pub fn list_host_auth_envs(&self) -> Result<HashMap<Uuid, String>, DbError> {
        let conn = self.lock_conn();
        let mut stmt =
            conn.prepare("SELECT id, auth_token_env FROM hosts WHERE auth_token_env IS NOT NULL")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (id_str, env_opt) = row?;
            if let (Ok(id), Some(env_var)) = (Uuid::parse_str(&id_str), env_opt) {
                let trimmed = env_var.trim();
                if !trimmed.is_empty() {
                    map.insert(id, trimmed.to_owned());
                }
            }
        }
        Ok(map)
    }

    // =========================================================================
    // Per-Bot Container Sandbox (`bots.sandbox_*`)
    // =========================================================================

    pub fn set_bot_sandbox(
        &self,
        bot_id: Uuid,
        mode: SandboxMode,
        image: Option<&str>,
        network_none: bool,
    ) -> Result<BotSandboxConfig, DbError> {
        let clean_image = image
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE bots
             SET sandbox_mode = ?1, sandbox_image = ?2, sandbox_network_none = ?3
             WHERE id = ?4",
            params![
                mode.as_str(),
                clean_image,
                i64::from(network_none),
                bot_id.to_string(),
            ],
        )?;
        if affected == 0 {
            return Err(DbError::BotNotFound(bot_id));
        }
        Ok(BotSandboxConfig {
            bot_id,
            mode,
            image: clean_image,
            network_none,
        })
    }

    pub fn get_bot_sandbox(&self, bot_id: Uuid) -> Result<BotSandboxConfig, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, sandbox_mode, sandbox_image, sandbox_network_none
             FROM bots WHERE id = ?1",
            params![bot_id.to_string()],
            row_to_bot_sandbox,
        )
        .optional()?
        .ok_or(DbError::BotNotFound(bot_id))
    }

    pub fn list_bot_sandboxes(&self) -> Result<Vec<BotSandboxConfig>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, sandbox_mode, sandbox_image, sandbox_network_none
             FROM bots ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_bot_sandbox)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // =========================================================================
    // Per-Job 64 KiB Persistent Scratchpad (`jobs.scratch`)
    // =========================================================================

    pub fn get_job_scratch(&self, job_id: Uuid) -> Result<String, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT scratch FROM jobs WHERE id = ?1",
            params![job_id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(DbError::JobNotFound(job_id))
    }

    pub fn update_job_scratch(&self, job_id: Uuid, scratch: &str) -> Result<String, DbError> {
        if scratch.len() > JOB_SCRATCH_MAX_BYTES {
            return Err(DbError::InvalidInput(format!(
                "job scratchpad exceeds 64 KiB limit ({} > {JOB_SCRATCH_MAX_BYTES} bytes)",
                scratch.len()
            )));
        }
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE jobs SET scratch = ?1 WHERE id = ?2",
            params![scratch, job_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::JobNotFound(job_id));
        }
        Ok(scratch.to_owned())
    }

    // =========================================================================
    // Kanban Remote CI Completion Contracts (`kanban_tasks.completion_contract`)
    // =========================================================================

    pub fn set_kanban_contract(
        &self,
        task_id: Uuid,
        completion_contract: Option<&str>,
    ) -> Result<Option<String>, DbError> {
        let validated = match completion_contract.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(validate_owner_repo(raw)?),
            None => None,
        };
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE kanban_tasks SET completion_contract = ?1, updated_at = ?2 WHERE id = ?3",
            params![validated, now, task_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::KanbanTaskNotFound(task_id));
        }
        Ok(validated)
    }

    pub fn get_kanban_contract(&self, task_id: Uuid) -> Result<Option<String>, DbError> {
        let conn = self.lock_conn();
        let row: Option<Option<String>> = conn
            .query_row(
                "SELECT completion_contract FROM kanban_tasks WHERE id = ?1",
                params![task_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        match row {
            Some(val) => Ok(val.filter(|s| !s.trim().is_empty())),
            None => Err(DbError::KanbanTaskNotFound(task_id)),
        }
    }

    pub fn list_kanban_contracts(&self) -> Result<Vec<(Uuid, String)>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, completion_contract
             FROM kanban_tasks
             WHERE completion_contract IS NOT NULL AND TRIM(completion_contract) != ''
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id_str, contract) = row?;
            if let Ok(id) = Uuid::parse_str(&id_str) {
                out.push((id, contract));
            }
        }
        Ok(out)
    }

    // =========================================================================
    // Portable `agentskills.io` Library Metadata & Curation (`library_item_meta`)
    // =========================================================================

    pub fn upsert_library_item_meta(&self, meta: &LibraryItemMeta) -> Result<(), DbError> {
        let bins_json = serde_json::to_string(&meta.requires_bins)?;
        let env_json = serde_json::to_string(&meta.requires_env)?;
        let os_json = serde_json::to_string(&meta.requires_os)?;
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO library_item_meta (
                item_id, source_url, pinned_sha, requires_bins_json, requires_env_json,
                requires_os_json, pinned, archived, use_count, last_used_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(item_id) DO UPDATE SET
                source_url = excluded.source_url,
                pinned_sha = excluded.pinned_sha,
                requires_bins_json = excluded.requires_bins_json,
                requires_env_json = excluded.requires_env_json,
                requires_os_json = excluded.requires_os_json,
                pinned = excluded.pinned,
                archived = excluded.archived,
                use_count = excluded.use_count,
                last_used_at = excluded.last_used_at",
            params![
                meta.item_id.to_string(),
                meta.source_url,
                meta.pinned_sha,
                bins_json,
                env_json,
                os_json,
                i64::from(meta.pinned),
                i64::from(meta.archived),
                i64::try_from(meta.use_count).unwrap_or(i64::MAX),
                meta.last_used_at.map(|dt| dt.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    pub fn get_library_item_meta(&self, item_id: Uuid) -> Result<Option<LibraryItemMeta>, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT item_id, source_url, pinned_sha, requires_bins_json, requires_env_json,
                    requires_os_json, pinned, archived, use_count, last_used_at
             FROM library_item_meta WHERE item_id = ?1",
            params![item_id.to_string()],
            row_to_library_meta,
        )
        .optional()
        .map_err(DbError::from)
    }

    pub fn list_library_item_meta_rows(&self) -> Result<HashMap<Uuid, LibraryItemMeta>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT item_id, source_url, pinned_sha, requires_bins_json, requires_env_json,
                    requires_os_json, pinned, archived, use_count, last_used_at
             FROM library_item_meta",
        )?;
        let rows = stmt.query_map([], row_to_library_meta)?;
        let mut map = HashMap::new();
        for row in rows {
            let meta = row?;
            map.insert(meta.item_id, meta);
        }
        Ok(map)
    }

    pub fn curate_library_item(
        &self,
        item_id: Uuid,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> Result<LibraryItemMeta, DbError> {
        let item = self.get_library_item(item_id)?;
        let mut meta = self
            .get_library_item_meta(item_id)?
            .unwrap_or_else(|| crate::library::default_meta_for_item(&item));
        if let Some(p) = pinned {
            meta.pinned = p;
        }
        if let Some(a) = archived {
            meta.archived = a;
        }
        self.upsert_library_item_meta(&meta)?;
        Ok(meta)
    }

    pub fn record_library_item_use(&self, item_id: Uuid) -> Result<(), DbError> {
        let item = self.get_library_item(item_id)?;
        let mut meta = self
            .get_library_item_meta(item_id)?
            .unwrap_or_else(|| crate::library::default_meta_for_item(&item));
        meta.use_count = meta.use_count.saturating_add(1);
        meta.last_used_at = Some(Utc::now());
        self.upsert_library_item_meta(&meta)
    }

    /// Marks unused, non-pinned skills older than `max_age_days` as `archived = 1`.
    /// Returns the IDs of skills that transitioned to archived.
    pub fn curate_stale_skills(
        &self,
        now: DateTime<Utc>,
        max_age_days: i64,
    ) -> Result<Vec<Uuid>, DbError> {
        let cutoff = now - Duration::days(max_age_days.max(1));
        let items = self.list_library()?;
        let existing_meta = self.list_library_item_meta_rows()?;
        let mut archived_ids = Vec::new();

        for item in items {
            if item.kind != hespa_proto::LibraryItemKind::Skill {
                continue;
            }
            let mut meta = existing_meta
                .get(&item.id)
                .cloned()
                .unwrap_or_else(|| crate::library::default_meta_for_item(&item));
            if meta.pinned || meta.archived {
                continue;
            }
            let reference_ts = meta.last_used_at.unwrap_or(item.created_at);
            if reference_ts < cutoff {
                meta.archived = true;
                self.upsert_library_item_meta(&meta)?;
                archived_ids.push(item.id);
            }
        }
        Ok(archived_ids)
    }

    // =========================================================================
    // Channel DM Pairing Codes (`channel_pairing_codes`)
    // =========================================================================

    pub fn purge_expired_pairing_codes(&self, now: DateTime<Utc>) -> Result<usize, DbError> {
        let conn = self.lock_conn();
        let deleted = conn.execute(
            "DELETE FROM channel_pairing_codes WHERE expires_at <= ?1",
            params![now.to_rfc3339()],
        )?;
        Ok(deleted)
    }

    pub fn create_pairing_code(
        &self,
        channel: ChannelKind,
        external_id: &str,
        display_name: &str,
        now: DateTime<Utc>,
    ) -> Result<ChannelPairingCode, DbError> {
        let ext = external_id.trim();
        if ext.is_empty() {
            return Err(DbError::InvalidInput(
                "external_id cannot be empty".to_owned(),
            ));
        }

        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let now_str = now.to_rfc3339();
        let _ = tx.execute(
            "DELETE FROM channel_pairing_codes WHERE expires_at <= ?1",
            params![now_str],
        );

        let user_active: i64 = tx.query_row(
            "SELECT COUNT(*) FROM channel_pairing_codes
             WHERE channel = ?1 AND external_id = ?2 AND expires_at > ?3",
            params![channel.as_str(), ext, now_str],
            |r| r.get(0),
        )?;
        if user_active >= MAX_ACTIVE_CODES_PER_USER {
            return Err(DbError::RateLimited(format!(
                "too many pending pairing codes for {} user `{ext}` (max {MAX_ACTIVE_CODES_PER_USER}/hour)",
                channel.as_str()
            )));
        }

        let total_active: i64 = tx.query_row(
            "SELECT COUNT(*) FROM channel_pairing_codes WHERE expires_at > ?1",
            params![now_str],
            |r| r.get(0),
        )?;
        if total_active >= MAX_TOTAL_ACTIVE_CODES {
            return Err(DbError::RateLimited(
                "global pairing code queue is full; approve or reject pending requests first"
                    .to_owned(),
            ));
        }

        let expires_at = now + Duration::hours(PAIRING_TTL_HOURS);
        let clean_name = display_name.trim().to_owned();

        // Retry code generation in the negligible chance of a collision.
        let mut chosen_code = String::new();
        for _ in 0..8 {
            let candidate = generate_pairing_code();
            let exists: bool = tx
                .query_row(
                    "SELECT 1 FROM channel_pairing_codes WHERE code = ?1",
                    params![candidate],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if !exists {
                chosen_code = candidate;
                break;
            }
        }
        if chosen_code.is_empty() {
            return Err(DbError::InvalidInput(
                "failed generating unique pairing code".to_owned(),
            ));
        }

        tx.execute(
            "INSERT INTO channel_pairing_codes (code, channel, external_id, display_name, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                chosen_code,
                channel.as_str(),
                ext,
                clean_name,
                now_str,
                expires_at.to_rfc3339(),
            ],
        )?;
        tx.commit()?;

        Ok(ChannelPairingCode {
            code: chosen_code,
            channel,
            external_id: ext.to_owned(),
            display_name: clean_name,
            created_at: now,
            expires_at,
        })
    }

    pub fn list_pairing_codes(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<ChannelPairingCode>, DbError> {
        let conn = self.lock_conn();
        let now_str = now.to_rfc3339();
        let _ = conn.execute(
            "DELETE FROM channel_pairing_codes WHERE expires_at <= ?1",
            params![now_str],
        );
        let mut stmt = conn.prepare(
            "SELECT code, channel, external_id, display_name, created_at, expires_at
             FROM channel_pairing_codes
             WHERE expires_at > ?1
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![now_str], row_to_pairing_code)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Consumes (deletes) a valid, non-expired pairing code and returns it.
    pub fn resolve_pairing_code(
        &self,
        code: &str,
        now: DateTime<Utc>,
    ) -> Result<ChannelPairingCode, DbError> {
        let normalized = code.trim().to_ascii_uppercase();
        if normalized.is_empty() {
            return Err(DbError::PairingCodeNotFound(String::new()));
        }
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let now_str = now.to_rfc3339();
        let _ = tx.execute(
            "DELETE FROM channel_pairing_codes WHERE expires_at <= ?1",
            params![now_str],
        );

        let entry = tx
            .query_row(
                "SELECT code, channel, external_id, display_name, created_at, expires_at
                 FROM channel_pairing_codes
                 WHERE code = ?1 AND expires_at > ?2",
                params![normalized, now_str],
                row_to_pairing_code,
            )
            .optional()?
            .ok_or_else(|| DbError::PairingCodeNotFound(normalized.clone()))?;

        tx.execute(
            "DELETE FROM channel_pairing_codes WHERE code = ?1",
            params![entry.code],
        )?;
        tx.commit()?;
        Ok(entry)
    }
}

fn row_to_bot_sandbox(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotSandboxConfig> {
    let id_str: String = row.get(0)?;
    let mode_str: String = row.get(1)?;
    let image: Option<String> = row.get(2)?;
    let network_none_i64: i64 = row.get(3)?;
    // Fail closed: an unrecognized stored mode must never degrade to `Off`.
    let mode = SandboxMode::from_str_loose(&mode_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            format!("unknown sandbox_mode `{mode_str}` (refusing to treat as off)").into(),
        )
    })?;
    Ok(BotSandboxConfig {
        bot_id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        mode,
        image: image.filter(|s| !s.trim().is_empty()),
        network_none: network_none_i64 != 0,
    })
}

fn row_to_library_meta(row: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryItemMeta> {
    let id_str: String = row.get(0)?;
    let source_url: Option<String> = row.get(1)?;
    let pinned_sha: Option<String> = row.get(2)?;
    let bins_json: String = row.get(3)?;
    let env_json: String = row.get(4)?;
    let os_json: String = row.get(5)?;
    let pinned_i64: i64 = row.get(6)?;
    let archived_i64: i64 = row.get(7)?;
    let use_count_i64: i64 = row.get(8)?;
    let last_used_str: Option<String> = row.get(9)?;

    Ok(LibraryItemMeta {
        item_id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        source_url,
        pinned_sha,
        requires_bins: serde_json::from_str(&bins_json).unwrap_or_default(),
        requires_env: serde_json::from_str(&env_json).unwrap_or_default(),
        requires_os: serde_json::from_str(&os_json).unwrap_or_default(),
        pinned: pinned_i64 != 0,
        archived: archived_i64 != 0,
        use_count: u64::try_from(use_count_i64.max(0)).unwrap_or(0),
        last_used_at: parse_opt_rfc3339(last_used_str),
        eligible: true,
        missing_requirements: Vec::new(),
    })
}

fn row_to_pairing_code(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChannelPairingCode> {
    let code: String = row.get(0)?;
    let channel_str: String = row.get(1)?;
    let external_id: String = row.get(2)?;
    let display_name: String = row.get(3)?;
    let created_str: String = row.get(4)?;
    let expires_str: String = row.get(5)?;

    Ok(ChannelPairingCode {
        code,
        channel: ChannelKind::from_str_loose(&channel_str).unwrap_or(ChannelKind::Telegram),
        external_id,
        display_name,
        created_at: parse_rfc3339_or_now(&created_str),
        expires_at: parse_rfc3339_or_now(&expires_str),
    })
}
