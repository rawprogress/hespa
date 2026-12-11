//! OpenAI-compatible endpoint bots: model listing, stored API keys and the per-bot
//! OpenCode profile written before each launch (see `crate::endpoint`).

use super::*;

use hespa_engine::secrets::{
    lookup_secrets_env, merge_secrets_env, remove_secrets_env, secrets_env_path,
};
use hespa_proto::{AuthMode, SandboxMode, SecretString, managed_key_env, normalize_base_url};

use crate::endpoint::{
    HESPA_MCP_SERVER, LAUNCH_FETCH_TIMEOUT, add_hespa_mcp_server, opencode_profile_dir,
    render_opencode_config, write_opencode_profile,
};

/// `base_url` / `api_key_env` of a custom-endpoint auth mode.
fn custom_endpoint(auth: &AuthMode) -> Option<(&str, &str)> {
    match auth {
        AuthMode::CustomEndpoint {
            base_url,
            api_key_env,
        } => Some((base_url.as_str(), api_key_env.as_str())),
        _ => None,
    }
}

impl SessionManager {
    /// `name` from the daemon environment, else from this daemon's `secrets.env`.
    fn resolve_secret(&self, name: &str) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .or_else(|| lookup_secrets_env(&secrets_env_path(self.store.data_dir()), name))
    }

    fn resolve_named_key(&self, name: &str) -> Result<Option<String>, String> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(None);
        }
        self.resolve_secret(name).map(Some).ok_or_else(|| {
            format!("`{name}` is not set in the daemon environment or in <data_dir>/secrets.env")
        })
    }

    /// Answers `list_endpoint_models`. Unreachable endpoints and rejected keys come back
    /// as `endpoint_models` with `error` set, so clients can show them inline.
    pub async fn list_endpoint_models(
        &self,
        base_url: Option<String>,
        api_key: Option<SecretString>,
        api_key_env: Option<String>,
        bot_id: Option<Uuid>,
        refresh: bool,
    ) -> Result<ServerFrame, ManagerError> {
        let bot = bot_id.map(|id| self.store.get_bot(id)).transpose()?;
        let bot_endpoint = bot.as_ref().and_then(|b| custom_endpoint(&b.auth_mode));
        let raw = base_url
            .filter(|u| !u.trim().is_empty())
            .or_else(|| bot_endpoint.map(|(url, _)| url.to_owned()))
            .ok_or_else(|| {
                ManagerError::CommandRefused(
                    "no endpoint base URL: pass `base_url` or the id of an endpoint bot".to_owned(),
                )
            })?;
        let base = normalize_base_url(&raw).map_err(ManagerError::CommandRefused)?;
        let reply = |models, cached, error| ServerFrame::EndpointModels {
            base_url: base.clone(),
            bot_id,
            models,
            cached,
            error,
        };
        let key = if let Some(key) = api_key.filter(|k| !k.is_blank()) {
            Some(key.expose().trim().to_owned())
        } else if let Some(env) = api_key_env.filter(|e| !e.trim().is_empty()) {
            match self.resolve_named_key(&env) {
                Ok(key) => key,
                Err(err) => return Ok(reply(Vec::new(), false, Some(err))),
            }
        } else if let Some((_, env)) = bot_endpoint {
            match self.resolve_named_key(env) {
                Ok(key) => key,
                Err(err) => return Ok(reply(Vec::new(), false, Some(err))),
            }
        } else {
            None
        };
        Ok(
            match self.endpoints.models(&base, key.as_deref(), refresh).await {
                Ok((models, cached)) => reply(models, cached, None),
                Err(err) => reply(Vec::new(), false, Some(err)),
            },
        )
    }

    /// Stores (or, when blank, removes) the API key of `bot_id` in
    /// `<data_dir>/secrets.env` under [`managed_key_env`] and points the bot's auth mode
    /// at it. Idle engine processes restart so the next turn uses the new key.
    pub async fn set_bot_api_key(
        &self,
        bot_id: Uuid,
        api_key: &SecretString,
    ) -> Result<Bot, ManagerError> {
        let bot = self.store.get_bot(bot_id)?;
        let key = api_key.expose().trim();
        if key.contains(['\n', '\r']) {
            return Err(ManagerError::CommandRefused(
                "the API key must be a single line".to_owned(),
            ));
        }
        let name = managed_key_env(bot_id);
        let new_env = if key.is_empty() {
            String::new()
        } else {
            name.clone()
        };
        let auth = match &bot.auth_mode {
            AuthMode::CustomEndpoint { base_url, .. } => AuthMode::CustomEndpoint {
                base_url: base_url.clone(),
                api_key_env: new_env,
            },
            AuthMode::ApiKey { .. } if !key.is_empty() => AuthMode::ApiKey { env_var: new_env },
            AuthMode::ApiKey { .. } => {
                return Err(ManagerError::CommandRefused(
                    "an API-key bot needs a key; switch it to its subscription login instead"
                        .to_owned(),
                ));
            }
            AuthMode::Subscription => {
                return Err(ManagerError::CommandRefused(format!(
                    "bot `{}` uses its subscription login; give it an API-key or custom-endpoint auth mode first",
                    bot.name
                )));
            }
        };
        let path = secrets_env_path(self.store.data_dir());
        if key.is_empty() {
            remove_secrets_env(&path, &[name.as_str()])?;
        } else {
            let mut values = std::collections::BTreeMap::new();
            values.insert(name.clone(), key.to_owned());
            merge_secrets_env(&path, &values)?;
        }
        let auth_changed = auth != bot.auth_mode;
        let updated = self
            .update_bot(
                bot_id,
                &UpdateBotSpec {
                    auth_mode: Some(auth),
                    ..UpdateBotSpec::default()
                },
            )
            .await?;
        if !auth_changed {
            // Same variable name, new value: the warm processes still hold the old key.
            self.stop_idle_bot_processes(bot_id).await?;
        }
        self.record_audit(
            Some(bot_id),
            None,
            "bot_api_key",
            if key.is_empty() {
                "API key removed"
            } else {
                "API key stored in secrets.env"
            },
        );
        Ok(updated)
    }

    /// Writes the OpenCode profile of an endpoint bot and returns the variables pointing
    /// OpenCode at it; empty for every other bot.
    pub(super) async fn endpoint_launch_env(
        &self,
        bot: &Bot,
    ) -> Result<Vec<(String, String)>, ManagerError> {
        let Some(endpoint) = bot.openai_endpoint() else {
            return Ok(Vec::new());
        };
        if self.store.get_bot_sandbox(bot.id)?.mode != SandboxMode::Off {
            return Err(ManagerError::CommandRefused(format!(
                "bot `{}` runs on an OpenAI-compatible endpoint, which does not support the container sandbox yet; turn the sandbox off (`hespa bot sandbox {} off`)",
                bot.name, bot.name
            )));
        }
        let base = normalize_base_url(endpoint.base_url).map_err(ManagerError::CommandRefused)?;
        let key = if endpoint.api_key_env.trim().is_empty() {
            None
        } else {
            Some(
                self.resolve_secret(endpoint.api_key_env)
                    .ok_or_else(|| EngineError::MissingEnvVar(endpoint.api_key_env.to_owned()))?,
            )
        };
        let models = match self.endpoints.cached(&base, key.as_deref()) {
            Some(models) => models,
            None => match tokio::time::timeout(
                LAUNCH_FETCH_TIMEOUT,
                self.endpoints.models(&base, key.as_deref(), false),
            )
            .await
            {
                Ok(Ok((models, _))) => models,
                Ok(Err(err)) => {
                    warn!(bot = %bot.name, error = %err, "could not list endpoint models; configuring only the bot's model");
                    Vec::new()
                }
                Err(_) => {
                    warn!(bot = %bot.name, "listing endpoint models timed out; configuring only the bot's model");
                    Vec::new()
                }
            },
        };
        let mut config =
            render_opencode_config(&base, key.is_some(), &models, bot.model.as_deref());
        let mcp_url = self.mcp_url.read().await.clone();
        if let Some(url) = &mcp_url {
            add_hespa_mcp_server(&mut config, url);
        }
        let dir = opencode_profile_dir(self.store.data_dir(), bot.id);
        let mut env = write_opencode_profile(&dir, &config)?;
        if mcp_url.is_some() {
            env.push((
                hespa_engine::acp::presets::PROFILE_MCP_SERVER_ENV.to_owned(),
                HESPA_MCP_SERVER.to_owned(),
            ));
        }
        Ok(env)
    }

    /// Removes what Hespa keeps for an endpoint bot: its OpenCode profile directory and
    /// a key stored in `secrets.env` under the bot's generated name.
    pub(super) fn cleanup_bot_secrets(&self, bot: &Bot) {
        let dir = opencode_profile_dir(self.store.data_dir(), bot.id);
        if dir.exists()
            && let Err(err) = std::fs::remove_dir_all(&dir)
        {
            warn!(bot = %bot.name, error = %err, "failed removing the bot's OpenCode profile");
        }
        let env = match &bot.auth_mode {
            AuthMode::CustomEndpoint { api_key_env, .. } => api_key_env.as_str(),
            AuthMode::ApiKey { env_var } => env_var.as_str(),
            AuthMode::Subscription => "",
        };
        if env == managed_key_env(bot.id)
            && let Err(err) = remove_secrets_env(&secrets_env_path(self.store.data_dir()), &[env])
        {
            warn!(bot = %bot.name, error = %err, "failed removing the bot's API key from secrets.env");
        }
    }
}
