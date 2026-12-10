use super::*;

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

        /// Optional env var holding an API key (defaults to subscription login).
        #[arg(long)]
        api_key_env: Option<String>,

        /// Optional custom OpenAI/Anthropic-compatible endpoint base URL (used with `--api-key-env`).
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

        #[arg(long)]
        persona: Option<String>,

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
            base_url,
            acp,
        } => {
            let acp = acp.to_config()?;
            let engine = engine_with_acp(engine, acp.as_ref()).await?;
            let abs_ws = match workspace {
                Some(w) if w.is_absolute() => w,
                Some(w) => std::env::current_dir()?.join(w),
                None => bots_dir.join(&name),
            };
            let auth_mode = match (base_url, api_key_env) {
                (Some(base_url), Some(api_key_env)) => AuthMode::CustomEndpoint {
                    base_url,
                    api_key_env,
                },
                (Some(_), None) => {
                    bail!("`--base-url` requires `--api-key-env <ENV_VAR>`");
                }
                (None, Some(env_var)) => AuthMode::ApiKey { env_var },
                (None, None) => AuthMode::Subscription,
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

            match recv_frame(&mut ws).await? {
                ServerFrame::BotCreated { bot, main_session } => {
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
            isolated_profile,
            acp,
        } => {
            let acp = acp.to_config()?;
            if engine.is_none()
                && model.is_none()
                && effort.is_none()
                && permissions.is_none()
                && persona.is_none()
                && isolated_profile.is_none()
                && acp.is_none()
            {
                bail!(
                    "specify at least one field to update (`--engine`, `--model`, `--effort`, `--permissions`, `--persona`, `--isolated-profile`, `--acp-preset`, `--acp-command`)"
                );
            }
            let engine: Option<EngineKind> = match (engine, &acp) {
                (None | Some(CliEngineKind::Acp), Some(_)) => Some(EngineKind::Acp),
                (Some(_), Some(_)) => {
                    bail!("`--acp-preset` / `--acp-command` require `--engine acp`")
                }
                (e, None) => e.map(Into::into),
            };
            let bot = find_bot_by_name_or_id(&mut ws, &name).await?;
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
                        auth_mode: None,
                        isolated_profile: isolated_profile.map(CliProfileSetting::to_setting),
                    },
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::BotUpdated { bot } => {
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
            match recv_frame(&mut ws).await? {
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
                match recv_frame(&mut ws).await? {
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
