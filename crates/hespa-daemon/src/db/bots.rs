//! Bot CRUD, Skill & MCP Library persistence, and Multi-Host registry.

use std::fs;
use std::path::Path;

use chrono::Utc;
use hespa_proto::{
    AcpAgentConfig, AuthMode, Bot, CreateBotSpec, CreateLibraryItemSpec, EngineKind, HostNode,
    LibraryItem, LibraryItemKind, PermissionMode, ReasoningEffort, Session, SessionKind,
    SessionStatus, UpdateBotSpec,
};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::user_core::normalize_user_core;
use super::{DbError, Store, parse_rfc3339_or_now};
use super::{USER_CORE_END, USER_CORE_START};

/// Returns the engine-native persona/instructions filename inside a bot workspace.
pub fn persona_filename(engine: EngineKind) -> &'static str {
    match engine {
        EngineKind::ClaudeCode => "CLAUDE.md",
        EngineKind::Codex | EngineKind::Antigravity | EngineKind::Acp => "AGENTS.md",
        EngineKind::Gemini => "GEMINI.md",
    }
}

impl Store {
    fn render_default_persona_md(&self, bot_name: &str, persona: &str) -> String {
        let mut content = format!("# {bot_name}\n\n");
        if !persona.trim().is_empty() {
            content.push_str(persona.trim());
            content.push_str("\n\n");
        }
        // Bare markers: `sync_workspace_user_core` fills them for the workspace (inline,
        // or a reference to the git-excluded copy inside a git work tree).
        content.push_str(USER_CORE_START);
        content.push('\n');
        content.push_str(USER_CORE_END);
        content.push('\n');
        content
    }

    /// Whether `existing` is still the default persona content seeded for `persona`
    /// (ignoring the User Core block's current content and the legacy `@` import form).
    fn is_default_persona_md(&self, existing: &str, bot_name: &str, persona: &str) -> bool {
        let user_md = self.shared_user_md_path();
        let expected = self.render_default_persona_md(bot_name, persona);
        normalize_user_core(existing, &user_md).trim()
            == normalize_user_core(&expected, &user_md).trim()
    }

    pub fn list_bots(&self) -> Result<Vec<Bot>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, name, engine, model, effort, auth_mode_json, workspace_path, persona, permissions, created_at, acp_json, isolated_profile
             FROM bots ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_bot)?;
        let mut bots = Vec::new();
        for row in rows {
            bots.push(row?);
        }
        Ok(bots)
    }

    pub fn get_bot(&self, bot_id: Uuid) -> Result<Bot, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, name, engine, model, effort, auth_mode_json, workspace_path, persona, permissions, created_at, acp_json, isolated_profile
             FROM bots WHERE id = ?1",
            params![bot_id.to_string()],
            row_to_bot,
        )
        .optional()?
        .ok_or(DbError::BotNotFound(bot_id))
    }

    pub fn get_bot_by_name(&self, name: &str) -> Result<Option<Bot>, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, name, engine, model, effort, auth_mode_json, workspace_path, persona, permissions, created_at, acp_json, isolated_profile
             FROM bots WHERE name = ?1",
            params![name],
            row_to_bot,
        )
        .optional()
        .map_err(DbError::from)
    }

    /// Creates a bot and its initial Main session atomically.
    pub fn create_bot(&self, spec: &CreateBotSpec) -> Result<(Bot, Session), DbError> {
        let clean_name = spec.name.trim();
        if clean_name.is_empty() {
            return Err(DbError::InvalidInput("bot name cannot be empty".to_owned()));
        }
        let acp = spec.acp.clone().filter(AcpAgentConfig::is_launchable);
        validate_acp(spec.engine, acp.as_ref())?;

        let now = Utc::now();
        let bot = Bot {
            acp,
            id: Uuid::new_v4(),
            name: clean_name.to_owned(),
            engine: spec.engine,
            model: spec.model.clone(),
            effort: spec.effort,
            auth_mode: spec.auth_mode.clone(),
            workspace_path: spec.workspace_path.clone(),
            persona: spec.persona.clone(),
            permissions: spec.permissions,
            created_at: now,
            isolated_profile: None,
        };
        let main_session = Session {
            context: None,
            id: Uuid::new_v4(),
            bot_id: bot.id,
            kind: SessionKind::Main,
            engine_session_id: Uuid::new_v4(),
            title: "Main".to_owned(),
            status: SessionStatus::Idle,
            parent_id: None,
            worktree_path: None,
            unread_count: 0,
            parked: None,
            last_seq: 0,
            pinned: false,
            archived: false,
            created_at: now,
            updated_at: now,
        };

        // Ensure workspace exists and seed the engine-native persona file if absent
        // so the bot folder works seamlessly even when invoked directly via its CLI.
        let ws = Path::new(&bot.workspace_path);
        fs::create_dir_all(ws)?;
        let persona_path = ws.join(persona_filename(bot.engine));
        if !persona_path.exists() {
            let content = self.render_default_persona_md(&bot.name, &bot.persona);
            fs::write(persona_path, content)?;
            self.sync_workspace_user_core(ws)?;
        }

        let auth_json = serde_json::to_string(&bot.auth_mode)?;
        let perm_json = serde_json::to_string(&bot.permissions)?;
        let acp_json = bot.acp.as_ref().map(serde_json::to_string).transpose()?;

        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let inserted = tx.execute(
            "INSERT INTO bots (id, name, engine, model, effort, auth_mode_json, workspace_path, persona, permissions, created_at, acp_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                bot.id.to_string(),
                bot.name,
                bot.engine.as_str(),
                bot.model,
                bot.effort.as_str(),
                auth_json,
                bot.workspace_path,
                bot.persona,
                perm_json,
                bot.created_at.to_rfc3339(),
                acp_json,
            ],
        );
        if let Err(rusqlite::Error::SqliteFailure(err, _)) = inserted
            && err.code == rusqlite::ErrorCode::ConstraintViolation
        {
            return Err(DbError::DuplicateBotName(bot.name));
        }
        inserted?;

        tx.execute(
            "INSERT INTO sessions (id, bot_id, kind, engine_session_id, title, status, parent_id, unread_count, last_seq, engine_started, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, 0, 0, 0, ?7, ?7)",
            params![
                main_session.id.to_string(),
                main_session.bot_id.to_string(),
                main_session.kind.as_str(),
                main_session.engine_session_id.to_string(),
                main_session.title,
                main_session.status.as_str(),
                now.to_rfc3339(),
            ],
        )?;
        tx.commit()?;

        Ok((bot, main_session))
    }

    /// Updates editable bot fields. Seeds or updates the engine-native persona file
    /// (`CLAUDE.md`, `AGENTS.md`, or `GEMINI.md`) only if it is absent or still matches
    /// the default seeded content, leaving hand-edited files intact.
    pub fn update_bot(&self, bot_id: Uuid, spec: &UpdateBotSpec) -> Result<Bot, DbError> {
        let mut bot = self.get_bot(bot_id)?;
        let old_engine = bot.engine;
        let old_persona = bot.persona.clone();

        if let Some(engine) = spec.engine {
            bot.engine = engine;
        }
        if let Some(ref persona) = spec.persona {
            bot.persona = persona.clone();
        }
        if let Some(ref model) = spec.model {
            bot.model = model.clone();
        }
        if let Some(effort) = spec.effort {
            bot.effort = effort;
        }
        if let Some(permissions) = spec.permissions {
            bot.permissions = permissions;
        }
        if let Some(ref auth_mode) = spec.auth_mode {
            bot.auth_mode = auth_mode.clone();
        }
        if let Some(ref acp) = spec.acp {
            bot.acp = Some(acp.clone()).filter(AcpAgentConfig::is_launchable);
        }
        if let Some(isolated) = spec.isolated_profile {
            bot.isolated_profile = isolated;
        }
        validate_acp(bot.engine, bot.acp.as_ref())?;

        let auth_json = serde_json::to_string(&bot.auth_mode)?;
        let perm_json = serde_json::to_string(&bot.permissions)?;
        let acp_json = bot.acp.as_ref().map(serde_json::to_string).transpose()?;

        {
            let conn = self.lock_conn();
            let affected = conn.execute(
                "UPDATE bots
                 SET engine = ?1, model = ?2, effort = ?3, auth_mode_json = ?4, persona = ?5, permissions = ?6, acp_json = ?7, isolated_profile = ?8
                 WHERE id = ?9",
                params![
                    bot.engine.as_str(),
                    bot.model,
                    bot.effort.as_str(),
                    auth_json,
                    bot.persona,
                    perm_json,
                    acp_json,
                    bot.isolated_profile,
                    bot.id.to_string(),
                ],
            )?;
            if affected == 0 {
                return Err(DbError::BotNotFound(bot_id));
            }
        }

        if spec.persona.is_some() || spec.engine.is_some() {
            let ws = Path::new(&bot.workspace_path);
            let updated_md = self.render_default_persona_md(&bot.name, &bot.persona);

            let target_file = ws.join(persona_filename(bot.engine));
            let should_update = if target_file.exists() {
                fs::read_to_string(&target_file)
                    .map(|existing| self.is_default_persona_md(&existing, &bot.name, &old_persona))
                    .unwrap_or(false)
            } else {
                true
            };
            if should_update {
                if let Some(parent) = target_file.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(&target_file, &updated_md);
            }

            // If the engine changed alongside a persona edit, also keep the previous
            // engine's persona file in sync only when it already exists and still
            // matches the untouched default seeded content.
            let old_filename = persona_filename(old_engine);
            let new_filename = persona_filename(bot.engine);
            if spec.persona.is_some() && old_filename != new_filename {
                let old_file = ws.join(old_filename);
                if old_file.exists()
                    && fs::read_to_string(&old_file)
                        .map(|existing| {
                            self.is_default_persona_md(&existing, &bot.name, &old_persona)
                        })
                        .unwrap_or(false)
                {
                    let _ = fs::write(&old_file, &updated_md);
                }
            }
            // Fill the freshly written bare markers (best effort, like the writes above;
            // the next engine spawn retries).
            let _ = self.sync_workspace_user_core(ws);
        }

        Ok(bot)
    }

    pub fn delete_bot(&self, bot_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let affected = tx.execute(
            "DELETE FROM bots WHERE id = ?1",
            params![bot_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::BotNotFound(bot_id));
        }
        let _ = tx.execute(
            "DELETE FROM events_fts WHERE bot_id = ?1",
            params![bot_id.to_string()],
        );
        tx.commit()?;
        Ok(())
    }

    // =========================================================================
    // Central Skill & MCP Library
    // =========================================================================

    pub fn list_library(&self) -> Result<Vec<LibraryItem>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, kind, name, description, content, created_at
             FROM library_items ORDER BY kind ASC, name ASC",
        )?;
        let rows = stmt.query_map([], row_to_library_item)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    pub fn get_library_item(&self, item_id: Uuid) -> Result<LibraryItem, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, kind, name, description, content, created_at
             FROM library_items WHERE id = ?1",
            params![item_id.to_string()],
            row_to_library_item,
        )
        .optional()?
        .ok_or(DbError::LibraryItemNotFound(item_id))
    }

    pub fn create_library_item(
        &self,
        spec: &CreateLibraryItemSpec,
    ) -> Result<LibraryItem, DbError> {
        let name = spec.name.trim();
        if name.is_empty() {
            return Err(DbError::InvalidInput(
                "library item name cannot be empty".to_owned(),
            ));
        }
        if spec.kind == LibraryItemKind::Mcp {
            let parsed: serde_json::Value = serde_json::from_str(&spec.content).map_err(|e| {
                DbError::InvalidInput(format!("MCP content must be valid JSON: {e}"))
            })?;
            if !parsed.is_object() {
                return Err(DbError::InvalidInput(
                    "MCP content must be a JSON object".to_owned(),
                ));
            }
        }

        let now = Utc::now();
        let item = LibraryItem {
            id: Uuid::new_v4(),
            kind: spec.kind,
            name: name.to_owned(),
            description: spec.description.trim().to_owned(),
            content: spec.content.clone(),
            created_at: now,
        };

        let conn = self.lock_conn();
        let inserted = conn.execute(
            "INSERT INTO library_items (id, kind, name, description, content, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                item.id.to_string(),
                item.kind.as_str(),
                item.name,
                item.description,
                item.content,
                item.created_at.to_rfc3339(),
            ],
        );
        if let Err(rusqlite::Error::SqliteFailure(err, _)) = inserted
            && err.code == rusqlite::ErrorCode::ConstraintViolation
        {
            return Err(DbError::InvalidInput(format!(
                "library {} `{}` already exists",
                item.kind.as_str(),
                item.name
            )));
        }
        inserted?;
        Ok(item)
    }

    pub fn delete_library_item(&self, item_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "DELETE FROM library_items WHERE id = ?1",
            params![item_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::LibraryItemNotFound(item_id));
        }
        Ok(())
    }

    pub fn assign_library_item(
        &self,
        bot_id: Uuid,
        item_id: Uuid,
        assigned: bool,
    ) -> Result<(), DbError> {
        let _ = self.get_bot(bot_id)?;
        let _ = self.get_library_item(item_id)?;

        let conn = self.lock_conn();
        if assigned {
            conn.execute(
                "INSERT OR IGNORE INTO bot_library (bot_id, item_id, assigned_at)
                 VALUES (?1, ?2, ?3)",
                params![
                    bot_id.to_string(),
                    item_id.to_string(),
                    Utc::now().to_rfc3339()
                ],
            )?;
        } else {
            conn.execute(
                "DELETE FROM bot_library WHERE bot_id = ?1 AND item_id = ?2",
                params![bot_id.to_string(), item_id.to_string()],
            )?;
        }
        Ok(())
    }

    pub fn list_bot_library_items(&self, bot_id: Uuid) -> Result<Vec<LibraryItem>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT l.id, l.kind, l.name, l.description, l.content, l.created_at
             FROM library_items l
             INNER JOIN bot_library bl ON bl.item_id = l.id
             WHERE bl.bot_id = ?1
             ORDER BY l.kind ASC, l.name ASC",
        )?;
        let rows = stmt.query_map(params![bot_id.to_string()], row_to_library_item)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    pub fn list_bot_library_ids(&self, bot_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT item_id FROM bot_library WHERE bot_id = ?1 ORDER BY assigned_at ASC",
        )?;
        let rows = stmt.query_map(params![bot_id.to_string()], |row| {
            let id_str: String = row.get(0)?;
            Ok(Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()))
        })?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        Ok(ids)
    }

    pub fn list_bots_with_library_item(&self, item_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT bot_id FROM bot_library WHERE item_id = ?1")?;
        let rows = stmt.query_map(params![item_id.to_string()], |row| {
            let id_str: String = row.get(0)?;
            Ok(Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()))
        })?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        Ok(ids)
    }

    // =========================================================================
    // Multi-Host Registry
    // =========================================================================

    pub fn list_hosts(&self) -> Result<Vec<HostNode>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, name, ws_url, tailscale_name, created_at
             FROM hosts ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_host)?;
        let mut hosts = Vec::new();
        for row in rows {
            hosts.push(row?);
        }
        Ok(hosts)
    }

    pub fn add_host(
        &self,
        name: &str,
        ws_url: &str,
        tailscale_name: Option<&str>,
    ) -> Result<HostNode, DbError> {
        let name = name.trim();
        let ws_url = ws_url.trim();
        if name.is_empty() || ws_url.is_empty() {
            return Err(DbError::InvalidInput(
                "host name and ws_url are required".to_owned(),
            ));
        }

        let now = Utc::now();
        let host = HostNode {
            id: Uuid::new_v4(),
            name: name.to_owned(),
            ws_url: ws_url.to_owned(),
            tailscale_name: tailscale_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            created_at: now,
        };

        let conn = self.lock_conn();
        let inserted = conn.execute(
            "INSERT INTO hosts (id, name, ws_url, tailscale_name, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                host.id.to_string(),
                host.name,
                host.ws_url,
                host.tailscale_name,
                host.created_at.to_rfc3339(),
            ],
        );
        if let Err(rusqlite::Error::SqliteFailure(err, _)) = inserted
            && err.code == rusqlite::ErrorCode::ConstraintViolation
        {
            return Err(DbError::InvalidInput(format!(
                "host `{}` already exists",
                host.name
            )));
        }
        inserted?;
        Ok(host)
    }

    pub fn remove_host(&self, host_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "DELETE FROM hosts WHERE id = ?1",
            params![host_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::HostNotFound(host_id));
        }
        Ok(())
    }
}

/// ACP bots need an agent to launch (a preset or a command).
fn validate_acp(engine: EngineKind, acp: Option<&AcpAgentConfig>) -> Result<(), DbError> {
    if engine == EngineKind::Acp && acp.is_none() {
        return Err(DbError::InvalidInput(
            "ACP bots need an agent: set a preset (e.g. `gemini`, `agy`, `opencode`) or a command"
                .to_owned(),
        ));
    }
    Ok(())
}

fn row_to_bot(row: &rusqlite::Row<'_>) -> rusqlite::Result<Bot> {
    let id_str: String = row.get(0)?;
    let name: String = row.get(1)?;
    let engine_str: String = row.get(2)?;
    let model: Option<String> = row.get(3)?;
    let effort_str: String = row.get(4)?;
    let auth_json: String = row.get(5)?;
    let workspace_path: String = row.get(6)?;
    let persona: String = row.get(7)?;
    let perm_json: String = row.get(8)?;
    let created_str: String = row.get(9)?;
    let acp_json: Option<String> = row.get(10)?;
    let isolated_profile: Option<bool> = row.get(11)?;

    let id = Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil());
    // A stored setting that no longer parses falls back to the default, but visibly:
    // logged and shown as a config issue in the clients and `hespa doctor`.
    let source = format!("bot:{name}");
    let auth_mode: AuthMode =
        crate::config_validate::parse_stored_or_default(&source, "auth_mode", &auth_json);
    let permissions: PermissionMode =
        crate::config_validate::parse_stored_or_default(&source, "permissions", &perm_json);
    let created_at = parse_rfc3339_or_now(&created_str);

    Ok(Bot {
        acp: acp_json.and_then(|raw| {
            crate::config_validate::parse_stored_or_default::<Option<_>>(&source, "acp", &raw)
        }),
        id,
        name,
        engine: EngineKind::parse_str(&engine_str),
        model,
        effort: ReasoningEffort::parse_str(&effort_str),
        auth_mode,
        workspace_path,
        persona,
        permissions,
        created_at,
        isolated_profile,
    })
}

fn row_to_library_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryItem> {
    let id_str: String = row.get(0)?;
    let kind_str: String = row.get(1)?;
    let name: String = row.get(2)?;
    let description: String = row.get(3)?;
    let content: String = row.get(4)?;
    let created_str: String = row.get(5)?;

    let kind = if kind_str == "mcp" {
        LibraryItemKind::Mcp
    } else {
        LibraryItemKind::Skill
    };

    Ok(LibraryItem {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        kind,
        name,
        description,
        content,
        created_at: parse_rfc3339_or_now(&created_str),
    })
}

fn row_to_host(row: &rusqlite::Row<'_>) -> rusqlite::Result<HostNode> {
    let id_str: String = row.get(0)?;
    let name: String = row.get(1)?;
    let ws_url: String = row.get(2)?;
    let tailscale_name: Option<String> = row.get(3)?;
    let created_str: String = row.get(4)?;

    Ok(HostNode {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        name,
        ws_url,
        tailscale_name,
        created_at: parse_rfc3339_or_now(&created_str),
    })
}
