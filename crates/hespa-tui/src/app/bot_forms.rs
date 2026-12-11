use super::*;

impl AppState {
    /// Returns detected engine statuses from `HelloAck.engines`, omitting deprecated
    /// `EngineKind::Gemini` unless installed on PATH (falling back to the 3 active CLI
    /// engines if `HelloAck` has not arrived yet).
    pub fn effective_engines(&self) -> Vec<EngineAvailability> {
        if !self.engines.is_empty() {
            return self
                .engines
                .iter()
                .filter(|e| e.available || e.engine != EngineKind::Gemini)
                .cloned()
                .collect();
        }
        vec![
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::ClaudeCode,
                available: self.claude_version.is_some(),
                version: self.claude_version.clone(),
                logged_in: self.claude_version.is_some(),
                models: Vec::new(),
            },
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::Codex,
                available: false,
                version: None,
                logged_in: false,
                models: Vec::new(),
            },
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::Antigravity,
                available: false,
                version: None,
                logged_in: false,
                models: Vec::new(),
            },
        ]
    }

    /// Returns selectable CLI engines for Onboarding, Create Bot, and Edit Bot modals.
    /// Omits deprecated `EngineKind::Gemini` when it is not available on PATH, unless
    /// `always_include == Some(EngineKind::Gemini)` (e.g. when editing an existing Gemini bot).
    pub fn visible_engine_choices(&self, always_include: Option<EngineKind>) -> Vec<EngineKind> {
        let gemini_ready = self
            .engines
            .iter()
            .any(|e| e.engine == EngineKind::Gemini && e.available);
        ENGINE_CHOICES
            .iter()
            .copied()
            .filter(|&k| {
                k != EngineKind::Gemini
                    || gemini_ready
                    || always_include == Some(EngineKind::Gemini)
            })
            .collect()
    }

    /// Engines offered by onboarding: the CLI engines (the guided first-bot flow has no ACP
    /// agent picker, so `ACP agent` bots are created from the New Bot modal instead) and an
    /// OpenAI-compatible endpoint, which continues in the endpoint form.
    pub fn onboarding_engine_choices(&self) -> Vec<OnboardingEngine> {
        self.visible_engine_choices(None)
            .into_iter()
            .filter(|k| *k != EngineKind::Acp)
            .map(OnboardingEngine::Cli)
            .chain(std::iter::once(OnboardingEngine::Endpoint))
            .collect()
    }

    /// Whether a bot on `engine` can run, from the daemon's engine detection (`Unknown`
    /// until the daemon reported its engines). For `ACP agent` the selected agent
    /// (`acp_agent`, a preset name or a custom command line) decides.
    pub fn engine_readiness(&self, engine: EngineKind, acp_agent: &str) -> EngineReadiness {
        if engine == EngineKind::Acp {
            return hespa_proto::acp_preset_readiness(&self.engines, acp_agent);
        }
        hespa_proto::engine_readiness(&self.engines, engine)
    }

    /// Readiness of an onboarding engine choice and the command that fixes it.
    pub fn onboarding_readiness(
        &self,
        choice: OnboardingEngine,
    ) -> (EngineReadiness, Option<&'static str>) {
        match choice {
            OnboardingEngine::Cli(engine) => {
                let readiness = self.engine_readiness(engine, "");
                (readiness, engine.fix_command(readiness))
            }
            OnboardingEngine::Endpoint => {
                let readiness = hespa_proto::endpoint_readiness(&self.engines);
                let fix = readiness
                    .blocks_creation()
                    .then_some(hespa_proto::OPENCODE_INSTALL_COMMAND);
                (readiness, fix)
            }
        }
    }

    /// Returns selectable `(label, model_id)` choices for `engine`, always starting with
    /// `("default", None)` followed by models discovered natively from `self.engines`.
    /// Falls back to Claude CLI aliases ONLY for `EngineKind::ClaudeCode` when offline/empty.
    pub fn models_for_engine(&self, engine: EngineKind) -> Vec<(String, Option<String>)> {
        let mut out = vec![("default".to_owned(), None)];
        let discovered = self
            .engines
            .iter()
            .find(|e| e.engine == engine)
            .map(|e| e.models.as_slice())
            .unwrap_or(&[]);
        if !discovered.is_empty() {
            for m in discovered {
                let display = m.display_name.trim();
                let label = if display.is_empty() || display.eq_ignore_ascii_case(&m.id) {
                    m.id.clone()
                } else {
                    display.to_owned()
                };
                out.push((label, Some(m.id.clone())));
            }
        } else if engine == EngineKind::ClaudeCode {
            out.push(("opus".to_owned(), Some("opus".to_owned())));
            out.push(("sonnet".to_owned(), Some("sonnet".to_owned())));
            out.push(("haiku".to_owned(), Some("haiku".to_owned())));
        }
        out
    }

    /// Returns model choices for the Edit Bot modal. If the bot is still on its original
    /// engine and has a custom model ID not in the discovered list, preserves it as an extra
    /// selectable entry so opening Edit Bot never drops custom models.
    pub fn models_for_edit_bot(
        &self,
        selected_engine: EngineKind,
        original_engine: EngineKind,
        original_model: Option<&str>,
    ) -> Vec<(String, Option<String>)> {
        let mut out = self.models_for_engine(selected_engine);
        if selected_engine == original_engine
            && let Some(orig) = original_model.map(str::trim).filter(|s| !s.is_empty())
            && !out.iter().any(|(_, id)| id.as_deref() == Some(orig))
        {
            out.push((orig.to_owned(), Some(orig.to_owned())));
        }
        out
    }

    /// Resolves a `/model <arg>` or custom picker string against `engine`'s discovered models:
    /// - `"default"` / `"cli"` / `"none"` / `"reset"` -> `None`
    /// - Matching discovered model ID or display name -> canonical model ID
    /// - Any other non-empty string -> passed through verbatim as a custom model ID
    pub fn resolve_model_arg(&self, engine: EngineKind, arg: &str) -> Option<String> {
        let parsed = parse_model_arg(arg)?;
        let choices = self.models_for_engine(engine);
        if let Some((_, Some(id))) = choices.iter().find(|(_, id)| {
            id.as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(&parsed))
        }) {
            return Some(id.clone());
        }
        if let Some((_, Some(id))) = choices
            .iter()
            .find(|(label, _)| label.eq_ignore_ascii_case(&parsed))
        {
            return Some(id.clone());
        }
        Some(parsed)
    }
}

/// `base`, or `base-2`, `base-3`, … when a bot already has that name (case-insensitive).
pub(crate) fn free_bot_name<'a>(base: &str, taken: impl Iterator<Item = &'a str>) -> String {
    let taken: std::collections::HashSet<String> = taken.map(str::to_lowercase).collect();
    if !taken.contains(&base.to_lowercase()) {
        return base.to_owned();
    }
    (2..)
        .map(|i| format!("{base}-{i}"))
        .find(|name| !taken.contains(&name.to_lowercase()))
        .unwrap_or_else(|| base.to_owned())
}

impl AppState {
    /// Opens the 2-step Guided Onboarding flow (Step 1: Engines, Step 2: First Bot).
    pub fn open_onboarding(&mut self) {
        let choices = self.onboarding_engine_choices();
        // Prefer an engine that is ready, then one that only needs a sign-in.
        let default_engine_idx = [EngineReadiness::Ready, EngineReadiness::NeedsSignIn]
            .iter()
            .find_map(|want| {
                choices.iter().position(|c| {
                    matches!(c, OnboardingEngine::Cli(_))
                        && self.onboarding_readiness(*c).0 == *want
                })
            })
            .unwrap_or(0);
        // Run again with bots present: `main-2`, … so the first bot is not hit.
        let name = free_bot_name("main", self.bots.iter().map(|b| b.name.as_str()));
        let workspace = self.default_workspace_for(&name);
        self.modal = Modal::Onboarding {
            step: 0,
            name,
            workspace,
            workspace_custom: false,
            engine_idx: default_engine_idx,
            perm_idx: 0,
            field: 0,
        };
    }

    /// Opens the Create Bot modal pre-filled with a clean default workspace.
    pub fn open_create_bot_modal(&mut self) {
        let choices = self.visible_engine_choices(None);
        let default_engine_idx = self
            .engines
            .iter()
            .find(|e| e.available)
            .and_then(|avail| choices.iter().position(|k| *k == avail.engine))
            .unwrap_or(0);
        let workspace = self.default_workspace_for("bot");
        self.modal = Modal::CreateBot {
            name: String::new(),
            workspace,
            workspace_custom: false,
            engine_idx: default_engine_idx,
            persona: String::new(),
            model_idx: 0,
            perm_idx: 0,
            acp_agent: self.default_acp_agent(),
            field: 0,
        };
    }

    /// Opens the Edit Bot modal pre-populated from the currently selected bot.
    pub fn open_edit_bot_modal(&mut self) -> bool {
        let Some(bot) = self.active_bot().cloned() else {
            self.status_banner = Some("No active bot to edit".to_owned());
            return false;
        };
        if bot.openai_endpoint().is_some() {
            return self.open_edit_endpoint_bot(&bot);
        }
        let choices = self.visible_engine_choices(Some(bot.engine));
        let engine_idx = choices.iter().position(|e| *e == bot.engine).unwrap_or(0);
        let model_choices = self.models_for_edit_bot(bot.engine, bot.engine, bot.model.as_deref());
        let model_idx = match bot.model.as_deref() {
            None => 0,
            Some(m) => model_choices
                .iter()
                .position(|(_, choice)| choice.as_deref() == Some(m))
                .unwrap_or(0),
        };
        let effort_idx = ReasoningEffort::ALL
            .iter()
            .position(|e| *e == bot.effort)
            .unwrap_or(0);
        let perm_idx = PERMISSION_CHOICES
            .iter()
            .position(|p| *p == bot.permissions)
            .unwrap_or(0);
        let sandbox_cfg = self.bot_sandboxes.get(&bot.id);
        let sandbox_idx = sandbox_cfg
            .and_then(|cfg| SANDBOX_MODE_CHOICES.iter().position(|m| *m == cfg.mode))
            .unwrap_or(0);
        let sandbox_network_none = sandbox_cfg.is_some_and(|cfg| cfg.network_none);
        let sandbox_image = sandbox_cfg.and_then(|cfg| cfg.image.clone());
        let acp_agent = bot
            .acp
            .as_ref()
            .map_or_else(|| self.default_acp_agent(), acp_agent_input);
        let profile_idx = PROFILE_CHOICES
            .iter()
            .position(|c| *c == bot.isolated_profile)
            .unwrap_or(0);
        self.modal = Modal::EditBot {
            bot_id: bot.id,
            bot_name: bot.name,
            original_engine: bot.engine,
            engine_idx,
            persona: bot.persona,
            model_idx,
            model_touched: false,
            original_model: bot.model,
            effort_idx,
            perm_idx,
            sandbox_idx,
            sandbox_network_none,
            sandbox_image,
            acp_agent,
            profile_idx,
            field: 0,
        };
        true
    }

    /// ACP presets detected by the daemon (`HelloAck.engines`), installed ones first.
    pub fn acp_presets(&self) -> Vec<AcpPresetInfo> {
        let mut presets: Vec<AcpPresetInfo> = self
            .engines
            .iter()
            .find(|e| e.engine == EngineKind::Acp)
            .map(|e| e.acp_presets.clone())
            .unwrap_or_default();
        presets.sort_by_key(|p| !p.available);
        presets
    }

    /// First installed ACP preset (pre-selected in the bot modals), else empty.
    pub(super) fn default_acp_agent(&self) -> String {
        self.acp_presets()
            .into_iter()
            .find(|p| p.available)
            .map(|p| p.name)
            .unwrap_or_default()
    }

    /// Cycles the ACP agent field through the detected presets (`step` = ±1).
    pub fn cycle_acp_agent(&self, current: &str, step: isize) -> String {
        let names: Vec<String> = self.acp_presets().into_iter().map(|p| p.name).collect();
        if names.is_empty() {
            return current.to_owned();
        }
        let len = names.len() as isize;
        let next = match names.iter().position(|n| n == current.trim()) {
            Some(i) => (i as isize + step).rem_euclid(len),
            None if step < 0 => len - 1,
            None => 0,
        };
        names[next as usize].clone()
    }

    /// Parses the ACP agent field: a detected preset name, or a command line.
    pub fn parse_acp_agent(&self, input: &str) -> Option<AcpAgentConfig> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        if self.acp_presets().iter().any(|p| p.name == trimmed) {
            return Some(AcpAgentConfig::from_preset(trimmed));
        }
        acp_config_from_command_line(trimmed)
    }

    /// Opens the instant `/model` picker pre-selected on the active bot's model.
    pub fn open_model_picker(&mut self) -> bool {
        let Some(bot) = self.active_bot().cloned() else {
            self.status_banner = Some("No active bot".to_owned());
            return false;
        };
        if bot.openai_endpoint().is_some() {
            return self.open_endpoint_model_switch(&bot);
        }
        let choices = self.models_for_engine(bot.engine);
        let selected = match bot.model.as_deref() {
            None => 0,
            Some(m) => choices
                .iter()
                .position(|(label, choice)| {
                    choice.as_deref() == Some(m) || label.eq_ignore_ascii_case(m)
                })
                .unwrap_or(0),
        };
        self.modal = Modal::ModelPicker {
            selected,
            custom: String::new(),
        };
        true
    }

    /// Opens the instant `/effort` picker pre-selected on the active bot's effort.
    pub fn open_effort_picker(&mut self) -> bool {
        let Some(bot) = self.active_bot() else {
            self.status_banner = Some("No active bot".to_owned());
            return false;
        };
        let selected = ReasoningEffort::ALL
            .iter()
            .position(|e| *e == bot.effort)
            .unwrap_or(0);
        self.modal = Modal::EffortPicker { selected };
        true
    }

    /// Opens the instant `/mode` picker pre-selected on the active bot's permission mode.
    pub fn open_mode_picker(&mut self) -> bool {
        let Some(bot) = self.active_bot() else {
            self.status_banner = Some("No active bot".to_owned());
            return false;
        };
        let selected = MODE_PICKER_CHOICES
            .iter()
            .position(|p| *p == bot.permissions)
            .unwrap_or(0);
        self.modal = Modal::ModePicker { selected };
        true
    }

    pub fn default_workspace_for(&self, name: &str) -> String {
        let slug: String = name
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let folder = if slug.is_empty() { "bot" } else { &slug };
        self.default_bots_dir
            .join(folder)
            .to_string_lossy()
            .into_owned()
    }

    // --- Rich composer editing helpers (char-indexed, UTF-8 safe) ---
}

impl AppState {
    pub fn build_create_bot_spec(&self) -> Option<CreateBotSpec> {
        match &self.modal {
            Modal::Onboarding {
                name,
                workspace,
                engine_idx,
                perm_idx,
                ..
            } => {
                if name.trim().is_empty() || workspace.trim().is_empty() {
                    return None;
                }
                let choices = self.onboarding_engine_choices();
                let engine = match choices.get(*engine_idx).copied() {
                    Some(OnboardingEngine::Cli(engine)) => engine,
                    // The endpoint continues in the endpoint form.
                    Some(OnboardingEngine::Endpoint) => return None,
                    None => EngineKind::ClaudeCode,
                };
                let permissions = ONBOARDING_PERMISSION_CHOICES
                    .get(*perm_idx)
                    .copied()
                    .unwrap_or(PermissionMode::BypassPermissions);
                Some(CreateBotSpec {
                    acp: None,
                    name: name.trim().to_owned(),
                    engine,
                    workspace_path: workspace.trim().to_owned(),
                    persona: String::new(),
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions,
                })
            }
            Modal::CreateBot {
                name,
                workspace,
                engine_idx,
                persona,
                model_idx,
                perm_idx,
                acp_agent,
                ..
            } => {
                if name.trim().is_empty() || workspace.trim().is_empty() {
                    return None;
                }
                let choices = self.visible_engine_choices(None);
                let engine = choices
                    .get(*engine_idx)
                    .copied()
                    .unwrap_or(EngineKind::ClaudeCode);
                let model = self
                    .models_for_engine(engine)
                    .get(*model_idx)
                    .and_then(|(_, m)| m.clone());
                let permissions = PERMISSION_CHOICES
                    .get(*perm_idx)
                    .copied()
                    .unwrap_or(PermissionMode::BypassPermissions);
                let acp = if engine == EngineKind::Acp {
                    Some(self.parse_acp_agent(acp_agent)?)
                } else {
                    None
                };
                Some(CreateBotSpec {
                    acp,
                    name: name.trim().to_owned(),
                    engine,
                    workspace_path: workspace.trim().to_owned(),
                    persona: persona.trim().to_owned(),
                    model,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions,
                })
            }
            _ => None,
        }
    }

    pub fn build_update_bot_spec(&self) -> Option<(Uuid, UpdateBotSpec)> {
        if let Modal::EditBot {
            bot_id,
            original_engine,
            engine_idx,
            persona,
            model_idx,
            model_touched,
            original_model,
            effort_idx,
            perm_idx,
            acp_agent,
            profile_idx,
            ..
        } = &self.modal
        {
            let choices = self.visible_engine_choices(Some(*original_engine));
            let engine = choices.get(*engine_idx).copied();
            let selected_engine = engine.unwrap_or(*original_engine);
            let acp = if selected_engine == EngineKind::Acp {
                let mut cfg = self.parse_acp_agent(acp_agent)?;
                // The modal edits the agent only: keep env vars set via CLI / Web.
                if let Some(prev) = self
                    .bots
                    .iter()
                    .find(|b| b.id == *bot_id)
                    .and_then(|b| b.acp.as_ref())
                {
                    cfg.env.clone_from(&prev.env);
                }
                Some(cfg)
            } else {
                None
            };
            let model = if *model_touched {
                Some(
                    self.models_for_edit_bot(
                        selected_engine,
                        *original_engine,
                        original_model.as_deref(),
                    )
                    .get(*model_idx)
                    .and_then(|(_, m)| m.clone()),
                )
            } else {
                None
            };
            let effort = ReasoningEffort::ALL.get(*effort_idx).copied();
            let permissions = PERMISSION_CHOICES.get(*perm_idx).copied();
            // Only Antigravity bots show (and send) the profile setting.
            let isolated_profile = (selected_engine == EngineKind::Antigravity)
                .then(|| PROFILE_CHOICES.get(*profile_idx).copied().unwrap_or(None));
            return Some((
                *bot_id,
                UpdateBotSpec {
                    acp,
                    engine,
                    persona: Some(persona.trim().to_owned()),
                    model,
                    effort,
                    permissions,
                    auth_mode: None,
                    isolated_profile,
                    force_persona: false,
                },
            ));
        }
        None
    }

    pub fn build_edit_bot_sandbox_config(&self) -> Option<BotSandboxConfig> {
        if let Modal::EditBot {
            bot_id,
            sandbox_idx,
            sandbox_network_none,
            sandbox_image,
            ..
        } = &self.modal
        {
            let mode = SANDBOX_MODE_CHOICES
                .get(*sandbox_idx)
                .copied()
                .unwrap_or(SandboxMode::Off);
            return Some(BotSandboxConfig {
                bot_id: *bot_id,
                mode,
                image: sandbox_image.clone(),
                network_none: *sandbox_network_none,
            });
        }
        None
    }
}
