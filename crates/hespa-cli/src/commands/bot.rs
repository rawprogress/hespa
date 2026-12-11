use super::*;
use hespa_proto::{PERSONA_NEXT_CONVERSATION_NOTE, PersonaSyncReport};

#[derive(Debug, Subcommand)]
pub enum BotAction {
    /// List all bots with engine, model, permission mode and workspace.
    List,
    /// Create a bot with its own workspace directory (engine, model, effort, permissions, persona).
    Create {
        name: String,

        #[arg(long, value_enum, default_value_t = CliEngineKind::Claude)]
        engine: CliEngineKind,

        #[arg(long)]
        workspace: Option<PathBuf>,

        #[arg(long, default_value = "")]
        persona: String,

        #[arg(long)]
        model: Option<String>,

        /// Reasoning effort (`default`, `low`, `medium`, `high`, `xhigh`, `max`).
        #[arg(long, default_value = "default")]
        effort: String,

        #[arg(long, value_enum, default_value_t = CliPermissionMode::Bypass)]
        permissions: CliPermissionMode,

        /// Optional env var holding an API key (defaults to subscription login). Resolved
        /// by the daemon from its environment, then from `<data_dir>/secrets.env`.
        #[arg(long, conflicts_with = "api_key_stdin")]
        api_key_env: Option<String>,

        /// Read the API key from stdin (prompted without echo on a terminal). The daemon
        /// stores it in `<data_dir>/secrets.env` (mode 0600); it never appears in argv.
        #[arg(long)]
        api_key_stdin: bool,

        /// Custom endpoint base URL. Required for `--engine openai-compatible`
        /// (e.g. `https://api.venice.ai/api/v1`, `http://localhost:11434/v1`); for Claude
        /// Code / Codex bots an Anthropic/OpenAI-compatible base URL.
        #[arg(long)]
        base_url: Option<String>,

        #[command(flatten)]
        acp: AcpArgs,
    },
    /// Update an existing bot's engine, model, effort, permission mode, or persona.
    Update {
        name: String,

        #[arg(long, value_enum)]
        engine: Option<CliEngineKind>,

        /// Model name, or `default`/`none` to clear the override.
        #[arg(long)]
        model: Option<String>,

        /// Reasoning effort (`default`, `low`, `medium`, `high`, `xhigh`, `max`).
        #[arg(long)]
        effort: Option<String>,

        #[arg(long, value_enum)]
        permissions: Option<CliPermissionMode>,

        /// New persona. It is written into every persona file of the bot workspace
        /// (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`) and applies from the next conversation.
        #[arg(long)]
        persona: Option<String>,

        /// Also overwrite the persona text in persona files that were edited by hand
        /// (evolved context and the User Core block are kept). Without `--persona`, the
        /// current persona is written.
        #[arg(long)]
        force_persona: bool,

        /// Endpoint bots (and custom-endpoint Claude/Codex bots): new base URL.
        #[arg(long)]
        base_url: Option<String>,

        /// Variable holding the API key (resolved by the daemon: environment, then
        /// `<data_dir>/secrets.env`). An empty value means no key.
        #[arg(long, conflicts_with_all = ["api_key_stdin", "clear_api_key"])]
        api_key_env: Option<String>,

        /// Read a new API key from stdin and store it in `<data_dir>/secrets.env`.
        #[arg(long, conflicts_with = "clear_api_key")]
        api_key_stdin: bool,

        /// Remove the stored API key (keyless local endpoints).
        #[arg(long)]
        clear_api_key: bool,

        /// Antigravity bots: run `agy acp` with a Hespa-owned profile for this bot
        /// (`on`), with your shared Antigravity profile (`off`), or follow
        /// `[engine.antigravity] isolated_profile` (`default`).
        #[arg(long, value_enum)]
        isolated_profile: Option<CliProfileSetting>,

        #[command(flatten)]
        acp: AcpArgs,
    },
    /// Delete a bot from Hespa (its workspace directory stays on disk).
    Delete { name: String },
    /// Configure fail-closed Docker/Podman container sandboxing for a bot.
    Sandbox {
        /// Bot name or UUID.
        bot: String,

        /// Sandbox backend (`off`, `docker`, or `podman`).
        #[arg(value_enum)]
        mode: CliSandboxMode,

        /// Optional container image override (e.g. `hespa-sandbox:latest`).
        #[arg(long)]
        image: Option<String>,

        /// Disable outbound container networking (`--network none`).
        #[arg(long)]
        network_none: bool,
    },
}

/// `hespa bot update --isolated-profile` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum CliProfileSetting {
    On,
    Off,
    Default,
}

impl CliProfileSetting {
    fn to_setting(self) -> Option<bool> {
        match self {
            Self::On => Some(true),
            Self::Off => Some(false),
            Self::Default => None,
        }
    }
}

/// Printed when an endpoint bot is created but `opencode` is not on `PATH`.
pub(crate) const OPENCODE_MISSING_HINT: &str = "Note: OpenAI-compatible endpoint bots run on OpenCode, which is not on PATH. Install it (https://opencode.ai, e.g. `brew install opencode` or `npm i -g opencode-ai`), then restart the daemon.";

/// Reads an API key from stdin: hidden input on a terminal, else the first line.
pub(crate) fn read_api_key() -> Result<SecretString> {
    let key = if io::stdin().is_terminal() {
        read_hidden_line("API key: ")?
    } else {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        line
    };
    let key = key.trim().to_owned();
    if key.is_empty() {
        bail!("no API key on stdin");
    }
    Ok(SecretString::new(key))
}

/// Prompts on stderr and reads one line from the terminal without echoing it.
pub(crate) fn read_hidden_line(prompt: &str) -> Result<String> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
    use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
    eprint!("{prompt}");
    io::stderr().flush()?;
    enable_raw_mode()?;
    let mut out = String::new();
    let result = loop {
        match read() {
            Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Enter => break Ok(()),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    break Err(anyhow::anyhow!("cancelled"));
                }
                KeyCode::Backspace => {
                    out.pop();
                }
                KeyCode::Char(c) => out.push(c),
                _ => {}
            },
            Ok(Event::Paste(text)) => out.push_str(&text),
            Ok(_) => {}
            Err(err) => break Err(err.into()),
        }
    };
    let _ = disable_raw_mode();
    eprintln!();
    result.map(|()| out)
}

/// Prints how a persona edit reached the bot's persona files (stderr, so `--json` output
/// stays parseable).
pub(crate) fn print_persona_sync(report: &PersonaSyncReport, bot_name: &str) {
    for message in report.skipped_messages() {
        eprintln!("Warning: {message}");
    }
    if report.has_hand_edited() {
        eprintln!("  To overwrite it: hespa bot update {bot_name} --force-persona");
    }
    if report.changed() {
        eprintln!("Note: {PERSONA_NEXT_CONVERSATION_NOTE}");
    }
}

/// Sends `set_bot_api_key` and waits for the updated bot.
pub(crate) async fn store_api_key(
    ws: &mut WsStream,
    bot_id: Uuid,
    api_key: SecretString,
) -> Result<hespa_proto::Bot> {
    send_frame(ws, &ClientFrame::SetBotApiKey { bot_id, api_key }).await?;
    loop {
        match crate::client::recv_matching(ws, |f| matches!(f, ServerFrame::BotUpdated { .. }))
            .await?
        {
            ServerFrame::BotUpdated { bot, .. } if bot.id == bot_id => return Ok(bot),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// The auth mode after `bot update --base-url / --api-key-env` (or a switch to
/// `--engine openai-compatible`).
pub(crate) fn updated_auth_mode(
    current: &AuthMode,
    to_endpoint: bool,
    base_url: Option<&str>,
    api_key_env: Option<&str>,
) -> Result<AuthMode> {
    let (cur_url, cur_env) = match current {
        AuthMode::CustomEndpoint {
            base_url,
            api_key_env,
        } => (Some(base_url.as_str()), api_key_env.as_str()),
        AuthMode::ApiKey { env_var } => (None, env_var.as_str()),
        AuthMode::Subscription => (None, ""),
    };
    let env = api_key_env.map_or(cur_env, str::trim).to_owned();
    match base_url.or(cur_url) {
        Some(url) => {
            let base_url = if to_endpoint || base_url.is_some() {
                normalize_base_url(url).map_err(|e| anyhow::anyhow!(e))?
            } else {
                url.to_owned()
            };
            Ok(AuthMode::CustomEndpoint {
                base_url,
                api_key_env: env,
            })
        }
        None if to_endpoint => {
            bail!("switching to `--engine openai-compatible` requires `--base-url <URL>`")
        }
        None if env.is_empty() => Ok(AuthMode::Subscription),
        None => Ok(AuthMode::ApiKey { env_var: env }),
    }
}

/// `isolated` / `shared` / `default` label of a bot's own profile setting.
pub(crate) fn profile_setting_label(setting: Option<bool>) -> &'static str {
    match setting {
        Some(true) => "isolated",
        Some(false) => "shared",
        None => "default",
    }
}

pub async fn run_bot_command(
    url: &str,
    bots_dir: &Path,
    action: BotAction,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        BotAction::List => {
            send_frame(&mut ws, &ClientFrame::ListBots).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Bots { bots } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&bots)?);
                    } else if bots.is_empty() {
                        println!("No bots configured.");
                    } else {
                        for b in bots {
                            let model = b.model.as_deref().unwrap_or("default");
                            println!(
                                "{:<14} {:<12} {:<16} {:<10} {:<18} {}",
                                b.name,
                                engine_label(&b),
                                model,
                                b.effort.as_str(),
                                b.permissions.as_cli_arg(),
                                b.workspace_path
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        BotAction::Create {
            name,
            engine,
            workspace,
            persona,
            model,
            effort,
            permissions,
            api_key_env,
            api_key_stdin,
            base_url,
            acp,
        } => {
            let acp = acp.to_config()?;
            let endpoint = matches!(engine, CliEngineKind::OpenaiCompatible);
            if endpoint && acp.is_some() {
                bail!("`--acp-*` options do not apply to `--engine openai-compatible`");
            }
            let engine = engine_with_acp(engine, acp.as_ref()).await?;
            let abs_ws = match workspace {
                Some(w) if w.is_absolute() => w,
                Some(w) => std::env::current_dir()?.join(w),
                None => bots_dir.join(&name),
            };
            let api_key = if api_key_stdin {
                Some(read_api_key()?)
            } else {
                None
            };
            let auth_mode = if endpoint {
                let Some(raw) = base_url else {
                    bail!(
                        "`--engine openai-compatible` requires `--base-url <URL>` (e.g. https://api.venice.ai/api/v1)"
                    );
                };
                let base_url = normalize_base_url(&raw).map_err(|e| anyhow::anyhow!(e))?;
                AuthMode::CustomEndpoint {
                    base_url,
                    api_key_env: api_key_env.unwrap_or_default(),
                }
            } else {
                match (base_url, api_key_env) {
                    (Some(base_url), Some(api_key_env)) => AuthMode::CustomEndpoint {
                        base_url,
                        api_key_env,
                    },
                    (Some(base_url), None) if api_key.is_some() => AuthMode::CustomEndpoint {
                        base_url,
                        api_key_env: String::new(),
                    },
                    (Some(_), None) => {
                        bail!(
                            "`--base-url` requires `--api-key-env <ENV_VAR>` or `--api-key-stdin`"
                        );
                    }
                    (None, Some(env_var)) => AuthMode::ApiKey { env_var },
                    (None, None) if api_key.is_some() => AuthMode::ApiKey {
                        env_var: String::new(),
                    },
                    (None, None) => AuthMode::Subscription,
                }
            };
            let acp = if endpoint {
                Some(endpoint_acp_config())
            } else {
                acp
            };
            send_frame(
                &mut ws,
                &ClientFrame::CreateBot {
                    spec: CreateBotSpec {
                        acp,
                        name,
                        engine,
                        workspace_path: abs_ws.to_string_lossy().into_owned(),
                        persona,
                        model,
                        effort: ReasoningEffort::parse_str(&effort),
                        auth_mode,
                        permissions: permissions.into(),
                    },
                },
            )
            .await?;

            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::BotCreated { .. })
            })
            .await?
            {
                ServerFrame::BotCreated { bot, main_session } => {
                    let bot = match api_key {
                        Some(key) => store_api_key(&mut ws, bot.id, key).await?,
                        None => bot,
                    };
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "bot": bot,
                                "main_session": main_session,
                            }))?
                        );
                    } else {
                        println!(
                            "Created bot `{}` (engine={}, id={}, main_session={}, workspace={})",
                            bot.name,
                            engine_label(&bot),
                            bot.id,
                            main_session.id,
                            bot.workspace_path
                        );
                        if let Some(ep) = bot.openai_endpoint() {
                            println!(
                                "Endpoint {} · model {} · API key {}",
                                ep.base_url,
                                bot.model.as_deref().unwrap_or("not set"),
                                ep.key_label()
                            );
                            if bot.model.is_none() {
                                println!(
                                    "Pick a model: `hespa models list --bot {}` then `hespa bot update {} --model <id>`.",
                                    bot.name, bot.name
                                );
                            }
                            if !hespa_engine::binary_exists_on_path("opencode") {
                                eprintln!("{OPENCODE_MISSING_HINT}");
                            }
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        BotAction::Update {
            name,
            engine,
            model,
            effort,
            permissions,
            persona,
            force_persona,
            base_url,
            api_key_env,
            api_key_stdin,
            clear_api_key,
            isolated_profile,
            acp,
        } => {
            let acp = acp.to_config()?;
            let auth_change = base_url.is_some() || api_key_env.is_some();
            if engine.is_none()
                && model.is_none()
                && effort.is_none()
                && permissions.is_none()
                && persona.is_none()
                && !force_persona
                && isolated_profile.is_none()
                && acp.is_none()
                && !auth_change
                && !api_key_stdin
                && !clear_api_key
            {
                bail!(
                    "specify at least one field to update (`--engine`, `--model`, `--effort`, `--permissions`, `--persona`, `--force-persona`, `--base-url`, `--api-key-env`, `--api-key-stdin`, `--clear-api-key`, `--isolated-profile`, `--acp-preset`, `--acp-command`)"
                );
            }
            let to_endpoint = matches!(engine, Some(CliEngineKind::OpenaiCompatible));
            if to_endpoint && acp.is_some() {
                bail!("`--acp-*` options do not apply to `--engine openai-compatible`");
            }
            let engine: Option<EngineKind> = match (engine, &acp) {
                (None | Some(CliEngineKind::Acp), Some(_)) => Some(EngineKind::Acp),
                (Some(_), Some(_)) => {
                    bail!("`--acp-preset` / `--acp-command` require `--engine acp`")
                }
                (e, None) => e.map(Into::into),
            };
            let api_key = if api_key_stdin {
                Some(read_api_key()?)
            } else if clear_api_key {
                Some(SecretString::default())
            } else {
                None
            };
            let bot = find_bot_by_name_or_id(&mut ws, &name).await?;
            let acp = if to_endpoint {
                Some(endpoint_acp_config())
            } else {
                acp
            };
            let auth_mode = if auth_change || to_endpoint {
                Some(updated_auth_mode(
                    &bot.auth_mode,
                    to_endpoint,
                    base_url.as_deref(),
                    api_key_env.as_deref(),
                )?)
            } else {
                None
            };
            let parsed_model = model.map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty()
                    || trimmed.eq_ignore_ascii_case("default")
                    || trimmed.eq_ignore_ascii_case("none")
                    || trimmed.eq_ignore_ascii_case("reset")
                {
                    None
                } else {
                    Some(trimmed.to_owned())
                }
            });
            let parsed_effort = effort.map(|raw| ReasoningEffort::parse_str(&raw));
            send_frame(
                &mut ws,
                &ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        acp,
                        engine,
                        persona,
                        model: parsed_model,
                        effort: parsed_effort,
                        permissions: permissions.map(Into::into),
                        auth_mode,
                        isolated_profile: isolated_profile.map(CliProfileSetting::to_setting),
                        force_persona,
                    },
                },
            )
            .await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::BotUpdated { .. })
            })
            .await?
            {
                ServerFrame::BotUpdated { bot, persona_sync } => {
                    if let Some(report) = &persona_sync {
                        print_persona_sync(report, &bot.name);
                    }
                    let bot = match api_key {
                        Some(key) => store_api_key(&mut ws, bot.id, key).await?,
                        None => bot,
                    };
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&bot)?);
                    } else {
                        let profile = if bot.engine == EngineKind::Antigravity {
                            format!(", profile={}", profile_setting_label(bot.isolated_profile))
                        } else {
                            String::new()
                        };
                        println!(
                            "Updated bot `{}` (engine={}, model={}, effort={}, permissions={}{profile}).",
                            bot.name,
                            engine_label(&bot),
                            bot.model.as_deref().unwrap_or("default"),
                            bot.effort.as_str(),
                            bot.permissions.as_cli_arg()
                        );
                        if isolated_profile.is_some() && bot.engine != EngineKind::Antigravity {
                            eprintln!(
                                "Note: `--isolated-profile` only applies to Antigravity bots (`--engine antigravity`)."
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        BotAction::Delete { name } => {
            let bot = find_bot_by_name(&mut ws, &name).await?;
            send_frame(&mut ws, &ClientFrame::DeleteBot { bot_id: bot.id }).await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::BotDeleted { .. })
            })
            .await?
            {
                ServerFrame::BotDeleted { .. } => println!("Deleted bot `{name}`."),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        BotAction::Sandbox {
            bot,
            mode,
            image,
            network_none,
        } => {
            let bot_obj = find_bot_by_name_or_id(&mut ws, &bot).await?;
            let sandbox_mode: SandboxMode = mode.into();
            send_frame(
                &mut ws,
                &ClientFrame::SetBotSandbox {
                    bot_id: bot_obj.id,
                    mode: sandbox_mode,
                    image: image.clone(),
                    network_none,
                },
            )
            .await?;
            let sandboxes = loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::BotSandboxes { .. })
                })
                .await?
                {
                    ServerFrame::BotSandboxes { sandboxes } => break sandboxes,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                let entry = sandboxes.into_iter().find(|s| s.bot_id == bot_obj.id);
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                println!(
                    "Updated sandbox for bot `{}`: mode={}, image={}, network_none={}.",
                    bot_obj.name,
                    sandbox_mode.as_str(),
                    image.as_deref().unwrap_or("default"),
                    network_none
                );
            }
        }
    }
    Ok(())
}
