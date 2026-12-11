//! OpenAI-compatible endpoint bots in the TUI: the create/edit form (`Modal::EndpointBot`),
//! the searchable model picker and the runtime model switch (`Modal::EndpointModels`).

use hespa_proto::{
    Bot, ClientFrame, CreateBotSpec, EndpointModelInfo, PermissionMode, SecretString,
    UpdateBotSpec, filter_endpoint_models, normalize_base_url,
};
use uuid::Uuid;

use super::{AppState, Modal, PERMISSION_CHOICES};

/// Form fields of [`EndpointBotForm`]; edit mode starts at [`FIELD_URL`].
pub const FIELD_NAME: usize = 0;
pub const FIELD_WORKSPACE: usize = 1;
pub const FIELD_URL: usize = 2;
pub const FIELD_KEY: usize = 3;
pub const FIELD_MODEL: usize = 4;
pub const FIELD_RIGHTS: usize = 5;
const FIELD_LAST: usize = FIELD_RIGHTS;

/// Searchable model list state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EndpointPicker {
    pub query: String,
    pub selected: usize,
}

/// Create (`bot_id == None`) or edit an endpoint bot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EndpointBotForm {
    pub bot_id: Option<Uuid>,
    pub name: String,
    pub workspace: String,
    pub workspace_custom: bool,
    pub base_url: String,
    /// A newly typed key (masked). Empty when editing keeps the current key.
    pub api_key: SecretString,
    /// Edit mode: where the current key comes from (`stored (••••••••)`, `$VAR`, `none`).
    pub key_label: String,
    /// Edit mode: remove the stored key on save (Delete on the key field).
    pub clear_key: bool,
    pub model: String,
    pub perm_idx: usize,
    pub field: usize,
    /// The model list is open over the form.
    pub picker: Option<EndpointPicker>,
    /// Opened from onboarding: creating the bot continues with the recipe gallery.
    pub onboarding: bool,
}

impl EndpointBotForm {
    pub fn is_edit(&self) -> bool {
        self.bot_id.is_some()
    }

    pub fn first_field(&self) -> usize {
        if self.is_edit() {
            FIELD_URL
        } else {
            FIELD_NAME
        }
    }

    pub fn next_field(&mut self) {
        self.field = if self.field >= FIELD_LAST {
            self.first_field()
        } else {
            self.field + 1
        };
    }

    pub fn prev_field(&mut self) {
        self.field = if self.field <= self.first_field() {
            FIELD_LAST
        } else {
            self.field - 1
        };
    }
}

/// The model list shown in the endpoint modals.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EndpointModelList {
    /// Endpoint the list belongs to (normalized base URL).
    pub base_url: String,
    pub models: Vec<EndpointModelInfo>,
    pub loading: bool,
    pub cached: bool,
    pub error: Option<String>,
}

impl EndpointModelList {
    /// Models without tool calling (the endpoint says so).
    pub fn without_tools(&self) -> usize {
        self.models.iter().filter(|m| m.lacks_tools()).count()
    }
}

/// Fake endpoint models for demo mode.
pub fn demo_endpoint_models() -> Vec<EndpointModelInfo> {
    let model = |id: &str, name: &str, ctx: u64, tools: bool, vision: bool| EndpointModelInfo {
        id: id.to_owned(),
        name: Some(name.to_owned()),
        context_length: Some(ctx),
        supports_tools: Some(tools),
        supports_vision: Some(vision),
        ..EndpointModelInfo::default()
    };
    let mut models = vec![
        model("demo-coder-large", "Demo Coder Large", 262_144, true, false),
        model("demo-coder-small", "Demo Coder Small", 131_072, true, false),
        model("demo-reasoner", "Demo Reasoner", 200_000, true, true),
        model("demo-vision", "Demo Vision", 128_000, true, true),
        model("demo-chat-uncensored", "Demo Chat", 32_768, false, false),
        model("demo-tiny", "Demo Tiny", 8_192, false, false),
    ];
    hespa_proto::sort_endpoint_models(&mut models);
    models
}

impl AppState {
    /// Opens the New Endpoint Bot form (`/new endpoint`, command menu, Ctrl+E in New Bot).
    pub fn open_create_endpoint_bot(&mut self, name: &str, workspace: Option<String>) {
        let workspace_custom = workspace.is_some();
        let workspace = workspace.unwrap_or_else(|| {
            self.default_workspace_for(if name.is_empty() { "bot" } else { name })
        });
        self.endpoint_models = EndpointModelList::default();
        self.modal = Modal::EndpointBot(Box::new(EndpointBotForm {
            name: name.to_owned(),
            workspace,
            workspace_custom,
            ..EndpointBotForm::default()
        }));
    }

    /// Opens the endpoint form for an existing endpoint bot (Edit Bot redirects here).
    pub fn open_edit_endpoint_bot(&mut self, bot: &Bot) -> bool {
        let Some(endpoint) = bot.openai_endpoint() else {
            return false;
        };
        let perm_idx = PERMISSION_CHOICES
            .iter()
            .position(|p| *p == bot.permissions)
            .unwrap_or(0);
        self.endpoint_models = EndpointModelList::default();
        self.modal = Modal::EndpointBot(Box::new(EndpointBotForm {
            bot_id: Some(bot.id),
            name: bot.name.clone(),
            workspace: bot.workspace_path.clone(),
            base_url: endpoint.base_url.to_owned(),
            key_label: endpoint.key_label(),
            model: bot.model.clone().unwrap_or_default(),
            perm_idx,
            field: FIELD_URL,
            ..EndpointBotForm::default()
        }));
        true
    }

    /// Opens the searchable runtime model switch for an endpoint bot (`/model`).
    pub fn open_endpoint_model_switch(&mut self, bot: &Bot) -> bool {
        let Some(endpoint) = bot.openai_endpoint() else {
            return false;
        };
        if self.endpoint_models.base_url != endpoint.base_url {
            self.endpoint_models = EndpointModelList {
                base_url: endpoint.base_url.to_owned(),
                ..EndpointModelList::default()
            };
        }
        self.modal = Modal::EndpointModels {
            bot_id: bot.id,
            picker: EndpointPicker::default(),
        };
        if self.endpoint_models.models.is_empty() {
            if self.demo_mode {
                let _ = self.endpoint_models_request(false);
            } else {
                self.endpoint_fetch_pending = true;
            }
        }
        true
    }

    /// The `list_endpoint_models` request queued by [`Self::open_endpoint_model_switch`],
    /// sent by the event loop.
    pub fn take_endpoint_models_request(&mut self) -> Option<ClientFrame> {
        if !std::mem::take(&mut self.endpoint_fetch_pending) {
            return None;
        }
        self.endpoint_models_request(false)
    }

    /// Indexes into `endpoint_models.models` matching `query`.
    pub fn filtered_endpoint_models(&self, query: &str) -> Vec<usize> {
        filter_endpoint_models(&self.endpoint_models.models, query)
    }

    /// Builds the `list_endpoint_models` request for the open endpoint modal and marks
    /// the list as loading. Demo mode fills fake models instead and returns `None`.
    pub fn endpoint_models_request(&mut self, refresh: bool) -> Option<ClientFrame> {
        let (base_url, api_key, bot_id) = match &self.modal {
            Modal::EndpointBot(form) => (
                form.base_url.clone(),
                (!form.api_key.is_blank()).then(|| form.api_key.clone()),
                form.bot_id,
            ),
            Modal::EndpointModels { bot_id, .. } => (
                self.bots
                    .iter()
                    .find(|b| b.id == *bot_id)
                    .and_then(Bot::openai_endpoint)
                    .map(|e| e.base_url.to_owned())
                    .unwrap_or_default(),
                None,
                Some(*bot_id),
            ),
            _ => return None,
        };
        let base_url = match normalize_base_url(&base_url) {
            Ok(url) => url,
            Err(err) => {
                self.endpoint_models = EndpointModelList {
                    error: Some(err),
                    ..EndpointModelList::default()
                };
                return None;
            }
        };
        if self.demo_mode {
            self.endpoint_models = EndpointModelList {
                base_url,
                models: demo_endpoint_models(),
                ..EndpointModelList::default()
            };
            return None;
        }
        self.endpoint_models = EndpointModelList {
            base_url: base_url.clone(),
            models: std::mem::take(&mut self.endpoint_models.models),
            loading: true,
            ..EndpointModelList::default()
        };
        Some(ClientFrame::ListEndpointModels {
            base_url: Some(base_url),
            api_key,
            api_key_env: None,
            bot_id,
            refresh,
        })
    }

    /// Applies an `endpoint_models` reply for the list currently shown.
    pub fn apply_endpoint_models(
        &mut self,
        base_url: String,
        models: Vec<EndpointModelInfo>,
        cached: bool,
        error: Option<String>,
    ) {
        if !self.endpoint_models.base_url.is_empty() && self.endpoint_models.base_url != base_url {
            return;
        }
        self.endpoint_models = EndpointModelList {
            base_url,
            models,
            loading: false,
            cached,
            error,
        };
    }

    /// Validated create spec and the key to store afterwards, or an error banner.
    pub fn build_endpoint_create(
        &self,
        form: &EndpointBotForm,
    ) -> Result<(CreateBotSpec, Option<SecretString>), String> {
        let name = form.name.trim();
        if name.is_empty() || form.workspace.trim().is_empty() {
            return Err("Name and workspace required".to_owned());
        }
        let base_url = normalize_base_url(&form.base_url)?;
        let model = Some(form.model.trim().to_owned()).filter(|m| !m.is_empty());
        let permissions = PERMISSION_CHOICES
            .get(form.perm_idx)
            .copied()
            .unwrap_or(PermissionMode::BypassPermissions);
        let spec = CreateBotSpec::openai_endpoint(
            name,
            form.workspace.trim(),
            base_url,
            "",
            model,
            permissions,
        );
        let key = (!form.api_key.is_blank()).then(|| form.api_key.clone());
        Ok((spec, key))
    }

    /// Validated update spec plus the key change (`Some(blank)` removes the stored key).
    pub fn build_endpoint_update(
        &self,
        form: &EndpointBotForm,
    ) -> Result<(Uuid, UpdateBotSpec, Option<SecretString>), String> {
        let Some(bot_id) = form.bot_id else {
            return Err("No bot to update".to_owned());
        };
        let bot = self
            .bots
            .iter()
            .find(|b| b.id == bot_id)
            .ok_or_else(|| "The bot no longer exists".to_owned())?;
        let base_url = normalize_base_url(&form.base_url)?;
        let current_env = bot
            .openai_endpoint()
            .map(|e| e.api_key_env.to_owned())
            .unwrap_or_default();
        let auth_mode = hespa_proto::AuthMode::CustomEndpoint {
            base_url,
            api_key_env: current_env,
        };
        let model = Some(form.model.trim().to_owned()).filter(|m| !m.is_empty());
        let spec = UpdateBotSpec {
            model: (model != bot.model).then_some(model),
            permissions: PERMISSION_CHOICES.get(form.perm_idx).copied(),
            auth_mode: (auth_mode != bot.auth_mode).then_some(auth_mode),
            ..UpdateBotSpec::default()
        };
        let key = if !form.api_key.is_blank() {
            Some(form.api_key.clone())
        } else if form.clear_key {
            Some(SecretString::default())
        } else {
            None
        };
        Ok((bot_id, spec, key))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use std::path::PathBuf;

    fn state() -> AppState {
        AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"))
    }

    #[test]
    fn form_cycles_fields_and_skips_name_when_editing() {
        let mut form = EndpointBotForm::default();
        form.prev_field();
        assert_eq!(form.field, FIELD_RIGHTS);
        form.next_field();
        assert_eq!(form.field, FIELD_NAME);
        form.bot_id = Some(Uuid::nil());
        form.field = FIELD_RIGHTS;
        form.next_field();
        assert_eq!(form.field, FIELD_URL);
        form.prev_field();
        assert_eq!(form.field, FIELD_RIGHTS);
    }

    #[test]
    fn demo_mode_lists_fake_models_and_builds_specs() {
        let mut s = state();
        s.open_create_endpoint_bot("venice", None);
        let Modal::EndpointBot(form) = &mut s.modal else {
            panic!("endpoint form");
        };
        form.base_url = "https://api.example.com/v1/".to_owned();
        form.api_key.push_str("sk-demo");
        form.model = "demo-coder-large".to_owned();
        assert!(s.endpoint_models_request(false).is_none());
        assert_eq!(s.endpoint_models.base_url, "https://api.example.com/v1");
        assert!(s.endpoint_models.without_tools() > 0);
        assert_eq!(s.filtered_endpoint_models("coder").len(), 2);
        let Modal::EndpointBot(form) = &s.modal else {
            panic!("endpoint form");
        };
        let (spec, key) = s.build_endpoint_create(form).unwrap();
        assert!(hespa_proto::is_endpoint_bot(
            spec.engine,
            spec.acp.as_ref(),
            &spec.auth_mode
        ));
        assert_eq!(spec.model.as_deref(), Some("demo-coder-large"));
        assert_eq!(key.unwrap().expose(), "sk-demo");
        assert!(spec.workspace_path.ends_with("venice"));
    }

    #[test]
    fn live_request_carries_typed_key_and_ignores_stale_replies() {
        let mut s = state();
        s.demo_mode = false;
        s.open_create_endpoint_bot("x", None);
        if let Modal::EndpointBot(form) = &mut s.modal {
            form.base_url = "http://localhost:11434/v1".to_owned();
            form.api_key.push_str("k");
        }
        let Some(ClientFrame::ListEndpointModels {
            base_url, api_key, ..
        }) = s.endpoint_models_request(true)
        else {
            panic!("request");
        };
        assert_eq!(base_url.as_deref(), Some("http://localhost:11434/v1"));
        assert_eq!(api_key.map(|k| k.expose().to_owned()).as_deref(), Some("k"));
        assert!(s.endpoint_models.loading);
        s.apply_endpoint_models(
            "http://other/v1".to_owned(),
            demo_endpoint_models(),
            false,
            None,
        );
        assert!(s.endpoint_models.loading);
        s.apply_endpoint_models(
            "http://localhost:11434/v1".to_owned(),
            Vec::new(),
            false,
            Some("connection failed".to_owned()),
        );
        assert!(!s.endpoint_models.loading);
        assert_eq!(
            s.endpoint_models.error.as_deref(),
            Some("connection failed")
        );
    }

    #[test]
    fn invalid_urls_are_reported() {
        let mut s = state();
        s.open_create_endpoint_bot("x", None);
        if let Modal::EndpointBot(form) = &mut s.modal {
            form.base_url = "localhost:11434".to_owned();
        }
        assert!(s.endpoint_models_request(false).is_none());
        assert!(s.endpoint_models.error.is_some());
        let Modal::EndpointBot(form) = &s.modal else {
            panic!("form");
        };
        assert!(s.build_endpoint_create(form).is_err());
    }
}
