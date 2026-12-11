//! First-bot step of `hespa onboard`: pick an engine that can actually run (CLI engines or
//! an OpenAI-compatible endpoint), and pick the permission mode with a plain-language
//! explanation of each mode.

use std::io::{self, IsTerminal};
use std::path::Path;

use anyhow::Result;
use hespa_proto::{
    AuthMode, ClientFrame, CreateBotSpec, DEFAULT_PERMISSION_MODE, EngineAvailability, EngineKind,
    EngineReadiness, OPENCODE_INSTALL_COMMAND, PermissionMode, ReasoningEffort, SecretString,
    ServerFrame, endpoint_acp_config, normalize_base_url, readiness_message,
};

use crate::client::{WsStream, recv_frame, send_frame};
use crate::ops::{prompt_line, prompt_yes_no};

/// Permission modes offered by `hespa onboard`, in the order they are listed.
pub(crate) const ONBOARD_PERMISSION_CHOICES: &[PermissionMode] = &[
    PermissionMode::BypassPermissions,
    PermissionMode::AcceptEdits,
    PermissionMode::Manual,
    PermissionMode::Plan,
];

/// Engine of the first bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StarterEngine {
    Cli(EngineKind),
    /// OpenAI-compatible endpoint, run through OpenCode.
    Endpoint,
}

impl StarterEngine {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Cli(engine) => engine.display_name(),
            Self::Endpoint => "OpenAI-compatible endpoint",
        }
    }
}

/// One selectable engine with its readiness and the command that fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StarterOption {
    pub engine: StarterEngine,
    pub readiness: EngineReadiness,
    pub fix: Option<&'static str>,
}

/// CLI spelling of a permission mode (`hespa bot create --permissions`).
pub(crate) const fn permission_cli_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::BypassPermissions => "bypass",
        PermissionMode::AcceptEdits => "accept-edits",
        PermissionMode::Manual => "manual",
        PermissionMode::Plan => "plan",
        PermissionMode::DontAsk => "dont-ask",
        PermissionMode::Auto => "auto",
    }
}

/// Parses a permission answer: a list number (1-based), a CLI name or a wire name.
pub(crate) fn parse_permission_choice(input: &str) -> Option<PermissionMode> {
    let trimmed = input.trim();
    if let Ok(n) = trimmed.parse::<usize>() {
        return n
            .checked_sub(1)
            .and_then(|i| ONBOARD_PERMISSION_CHOICES.get(i))
            .copied();
    }
    let norm = trimmed.to_ascii_lowercase().replace(['-', '_'], "");
    [
        PermissionMode::BypassPermissions,
        PermissionMode::AcceptEdits,
        PermissionMode::Manual,
        PermissionMode::Plan,
        PermissionMode::DontAsk,
        PermissionMode::Auto,
    ]
    .into_iter()
    .find(|m| {
        norm == permission_cli_name(*m).replace('-', "")
            || norm == m.as_cli_arg().to_ascii_lowercase()
    })
}

/// Lists the permission modes with one plain sentence each.
pub(crate) fn permission_menu() -> String {
    let mut out = String::from(
        "  Permission mode: what may the bot do without asking you? (change later with `/mode` or `hespa bot update --permissions`)\n",
    );
    for (i, mode) in ONBOARD_PERMISSION_CHOICES.iter().copied().enumerate() {
        let default = if mode == DEFAULT_PERMISSION_MODE {
            "  [default]"
        } else {
            ""
        };
        out.push_str(&format!(
            "    {}. {:<13} {}{default}\n",
            i + 1,
            permission_cli_name(mode),
            mode.plain_description()
        ));
    }
    out
}

/// Asks for the permission mode (or uses `preset` / the default without a terminal).
pub(crate) fn choose_permission_mode(
    preset: Option<PermissionMode>,
    interactive: bool,
) -> Result<PermissionMode> {
    if let Some(mode) = preset {
        println!(
            "  Permission mode: {} — {}",
            permission_cli_name(mode),
            mode.plain_description()
        );
        return Ok(mode);
    }
    if !interactive {
        println!(
            "  Permission mode: {} (default) — {}",
            permission_cli_name(DEFAULT_PERMISSION_MODE),
            DEFAULT_PERMISSION_MODE.plain_description()
        );
        return Ok(DEFAULT_PERMISSION_MODE);
    }
    print!("{}", permission_menu());
    loop {
        let answer = prompt_line(
            "  Permission mode",
            permission_cli_name(DEFAULT_PERMISSION_MODE),
            false,
        )?;
        match parse_permission_choice(&answer) {
            Some(mode) => {
                println!(
                    "  → {}: {}",
                    permission_cli_name(mode),
                    mode.plain_description()
                );
                return Ok(mode);
            }
            None => println!(
                "  Unknown mode `{answer}`: enter a number (1-{}) or bypass / accept-edits / manual / plan.",
                ONBOARD_PERMISSION_CHOICES.len()
            ),
        }
    }
}

/// Engines `hespa onboard` offers for the first bot (no ACP agent picker here; Gemini CLI
/// only when installed), followed by the OpenAI-compatible endpoint.
pub(crate) fn starter_options(engines: &[EngineAvailability]) -> Vec<StarterOption> {
    let mut out: Vec<StarterOption> = engines
        .iter()
        .filter(|e| e.engine != EngineKind::Acp && (e.available || e.engine != EngineKind::Gemini))
        .map(|e| {
            let readiness = e.readiness();
            StarterOption {
                engine: StarterEngine::Cli(e.engine),
                readiness,
                fix: e.engine.fix_command(readiness),
            }
        })
        .collect();
    let readiness = hespa_proto::endpoint_readiness(engines);
    out.push(StarterOption {
        engine: StarterEngine::Endpoint,
        readiness,
        fix: readiness
            .blocks_creation()
            .then_some(OPENCODE_INSTALL_COMMAND),
    });
    out
}

/// Default pick: the first CLI engine that is ready, then one that only needs a sign-in.
/// `None` when no CLI engine is installed (an endpoint needs a URL, so it is never the
/// silent default).
pub(crate) fn default_starter(options: &[StarterOption]) -> Option<usize> {
    [EngineReadiness::Ready, EngineReadiness::NeedsSignIn]
        .iter()
        .find_map(|want| {
            options
                .iter()
                .position(|o| matches!(o.engine, StarterEngine::Cli(_)) && o.readiness == *want)
        })
}

/// Parses an engine answer: a list number (1-based) or an engine name.
pub(crate) fn parse_engine_choice(input: &str, options: &[StarterOption]) -> Option<usize> {
    let trimmed = input.trim();
    if let Ok(n) = trimmed.parse::<usize>() {
        return n.checked_sub(1).filter(|i| *i < options.len());
    }
    let norm = trimmed.to_ascii_lowercase();
    options.iter().position(|o| match o.engine {
        StarterEngine::Cli(engine) => {
            norm == engine.as_str()
                || norm == engine.display_name().to_ascii_lowercase()
                || matches!(
                    (engine, norm.as_str()),
                    (EngineKind::ClaudeCode, "claude") | (EngineKind::Antigravity, "agy")
                )
        }
        StarterEngine::Endpoint => matches!(
            norm.as_str(),
            "endpoint" | "openai-compatible" | "openai_compatible" | "openai"
        ),
    })
}

/// Picks the engine of the first bot. Engines that are not installed are refused with the
/// install command; a missing sign-in is a warning. Returns `None` to skip the bot.
pub(crate) fn choose_starter_engine(
    engines: &[EngineAvailability],
    interactive: bool,
) -> Result<Option<StarterEngine>> {
    let options = starter_options(engines);
    let default = default_starter(&options);
    if !interactive {
        return Ok(default.and_then(|i| options.get(i)).map(|o| {
            warn_sign_in(o);
            o.engine
        }));
    }
    println!("  Engine for the first bot:");
    for (i, o) in options.iter().enumerate() {
        let status = match (o.readiness, o.fix) {
            (EngineReadiness::NotInstalled, Some(fix)) => format!("not installed — install: {fix}"),
            (EngineReadiness::NeedsSignIn, Some(fix)) => {
                format!("installed, no sign-in detected — sign in: {fix}")
            }
            (r, _) => r.badge().to_owned(),
        };
        println!("    {}. {:<28} {status}", i + 1, o.engine.label());
    }
    let default_answer = default.map_or_else(|| "skip".to_owned(), |i| (i + 1).to_string());
    loop {
        let answer = prompt_line("  Engine (number, or `skip`)", &default_answer, false)?;
        if answer.trim().eq_ignore_ascii_case("skip") {
            return Ok(None);
        }
        let Some(option) = parse_engine_choice(&answer, &options).and_then(|i| options.get(i))
        else {
            println!("  Unknown engine `{answer}`.");
            continue;
        };
        if option.readiness.blocks_creation() {
            // Never create a bot that cannot run.
            if let Some(msg) =
                readiness_message(option.engine.label(), option.readiness, option.fix)
            {
                println!("  ✗ {msg}");
            }
            println!(
                "    Pick another engine, or `skip` and run `hespa onboard` again after installing."
            );
            continue;
        }
        warn_sign_in(option);
        return Ok(Some(option.engine));
    }
}

fn warn_sign_in(option: &StarterOption) {
    if option.readiness == EngineReadiness::NeedsSignIn
        && let Some(msg) = readiness_message(option.engine.label(), option.readiness, option.fix)
    {
        println!(
            "  ⚠ {msg}\n    The bot is created anyway; its first turn fails until you sign in."
        );
    }
}

/// Prints why no bot was created when no engine can run.
pub(crate) fn print_no_engine_hint() {
    println!(
        "  ⚠ No installed engine found, so no bot was created (a bot without an engine cannot run)."
    );
    println!(
        "    Install one of the engines listed in step 1, then run `hespa onboard` again or `hespa bot create <name>`."
    );
}

/// Asks for base URL, key and model and creates an OpenAI-compatible endpoint bot.
pub(crate) async fn create_endpoint_starter_bot(
    ws: &mut WsStream,
    bot_name: &str,
    ws_path: &Path,
    permissions: PermissionMode,
) -> Result<Option<String>> {
    let base_url = loop {
        let raw = prompt_line(
            "  Endpoint base URL (e.g. https://api.venice.ai/api/v1, http://localhost:11434/v1)",
            "",
            false,
        )?;
        match normalize_base_url(&raw) {
            Ok(url) => break url,
            Err(err) => {
                println!("  {err}");
                if !io::stdin().is_terminal() {
                    return Ok(None);
                }
            }
        }
    };
    let key = if io::stdin().is_terminal() {
        let raw = crate::commands::read_hidden_line("  API key (empty for local servers): ")?;
        let raw = raw.trim().to_owned();
        (!raw.is_empty()).then(|| SecretString::new(raw))
    } else {
        None
    };
    let model = pick_endpoint_model(ws, &base_url, key.clone()).await?;
    send_frame(
        ws,
        &ClientFrame::CreateBot {
            spec: CreateBotSpec {
                acp: Some(endpoint_acp_config()),
                name: bot_name.to_owned(),
                engine: EngineKind::Acp,
                model: (!model.is_empty()).then_some(model),
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::CustomEndpoint {
                    base_url: base_url.clone(),
                    api_key_env: String::new(),
                },
                workspace_path: ws_path.display().to_string(),
                persona: String::new(),
                permissions,
            },
        },
    )
    .await?;
    loop {
        match crate::client::recv_matching(ws, |f| matches!(f, ServerFrame::BotCreated { .. }))
            .await?
        {
            ServerFrame::BotCreated { bot, .. } => {
                if let Some(key) = key {
                    crate::commands::store_api_key(ws, bot.id, key).await?;
                }
                println!(
                    "  ✓ Created endpoint bot `@{}` ({base_url}, model {}) at {}.",
                    bot.name,
                    bot.model.as_deref().unwrap_or("not set"),
                    bot.workspace_path
                );
                if bot.model.is_none() {
                    println!(
                        "    Pick a model: `hespa models list --bot {0}` then `hespa bot update {0} --model <id>`.",
                        bot.name
                    );
                }
                return Ok(Some(format!("@{} (OpenAI-compatible endpoint)", bot.name)));
            }
            ServerFrame::Error { message, .. } => {
                println!("  ⚠ Could not create bot `@{bot_name}`: {message}");
                return Ok(None);
            }
            _ => {}
        }
    }
}

/// Lists the endpoint's models through the daemon and asks for one (empty = later).
async fn pick_endpoint_model(
    ws: &mut WsStream,
    base_url: &str,
    api_key: Option<SecretString>,
) -> Result<String> {
    send_frame(
        ws,
        &ClientFrame::ListEndpointModels {
            base_url: Some(base_url.to_owned()),
            api_key_env: None,
            api_key,
            bot_id: None,
            refresh: false,
        },
    )
    .await?;
    let models = loop {
        match recv_frame(ws).await? {
            ServerFrame::EndpointModels { models, error, .. } => {
                if let Some(err) = error {
                    println!("  ⚠ Could not list models: {err}");
                }
                break models;
            }
            ServerFrame::Error { message, .. } => {
                println!("  ⚠ Could not list models: {message}");
                break Vec::new();
            }
            _ => {}
        }
    };
    let default = models
        .iter()
        .find(|m| !m.lacks_tools())
        .map(|m| m.id.clone())
        .unwrap_or_default();
    if !models.is_empty() {
        const SHOWN: usize = 15;
        let shown: Vec<_> = models.iter().take(SHOWN).cloned().collect();
        print!("{}", crate::commands::models_table(base_url, &shown));
        if models.len() > SHOWN {
            println!(
                "  … {} more: `hespa models list --base-url {base_url}`",
                models.len() - SHOWN
            );
        }
    }
    let model = prompt_line("  Model id (empty: pick later)", &default, false)?;
    if let Some(m) = models.iter().find(|m| m.id == model.trim())
        && m.lacks_tools()
        && !prompt_yes_no(
            "  This model does not report tool calling; agent turns need tools. Use it anyway?",
            false,
            false,
        )?
    {
        return Ok(String::new());
    }
    Ok(model.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::AcpPresetInfo;

    fn avail(engine: EngineKind, available: bool, logged_in: bool) -> EngineAvailability {
        EngineAvailability {
            engine,
            available,
            version: None,
            logged_in,
            models: Vec::new(),
            acp_presets: Vec::new(),
        }
    }

    #[test]
    fn permission_answers_parse_numbers_and_names() {
        assert_eq!(
            parse_permission_choice(""),
            None,
            "empty input falls back to the prompt default"
        );
        assert_eq!(
            parse_permission_choice("1"),
            Some(PermissionMode::BypassPermissions)
        );
        assert_eq!(parse_permission_choice("3"), Some(PermissionMode::Manual));
        assert_eq!(parse_permission_choice("9"), None);
        assert_eq!(
            parse_permission_choice("accept-edits"),
            Some(PermissionMode::AcceptEdits)
        );
        assert_eq!(
            parse_permission_choice("acceptEdits"),
            Some(PermissionMode::AcceptEdits)
        );
        assert_eq!(
            parse_permission_choice("bypassPermissions"),
            Some(PermissionMode::BypassPermissions)
        );
        assert_eq!(parse_permission_choice("Plan"), Some(PermissionMode::Plan));
        let menu = permission_menu();
        assert!(menu.contains("1. bypass"));
        assert!(menu.contains("[default]"));
        assert!(menu.contains("without asking you"));
    }

    #[test]
    fn starter_engine_defaults_and_refusals() {
        let mut acp = avail(EngineKind::Acp, true, true);
        acp.acp_presets.push(AcpPresetInfo {
            name: "opencode".to_owned(),
            display_name: "OpenCode".to_owned(),
            command: "opencode".to_owned(),
            args: vec!["acp".to_owned()],
            available: false,
            version: None,
        });
        let engines = vec![
            avail(EngineKind::ClaudeCode, false, false),
            avail(EngineKind::Codex, true, false),
            avail(EngineKind::Gemini, false, false),
            avail(EngineKind::Antigravity, true, true),
            acp,
        ];
        let options = starter_options(&engines);
        let names: Vec<_> = options.iter().map(|o| o.engine).collect();
        assert_eq!(
            names,
            vec![
                StarterEngine::Cli(EngineKind::ClaudeCode),
                StarterEngine::Cli(EngineKind::Codex),
                StarterEngine::Cli(EngineKind::Antigravity),
                StarterEngine::Endpoint,
            ]
        );
        // Ready beats "needs sign-in".
        assert_eq!(default_starter(&options), Some(2));
        assert_eq!(
            options[0].fix,
            Some("curl -fsSL https://claude.ai/install.sh | bash")
        );
        assert_eq!(options[1].fix, Some("codex login"));
        assert_eq!(options[3].fix, Some(OPENCODE_INSTALL_COMMAND));
        assert!(options[3].readiness.blocks_creation());

        // Without a terminal, nothing installed means no bot at all.
        let none = vec![
            avail(EngineKind::ClaudeCode, false, false),
            avail(EngineKind::Codex, false, false),
        ];
        assert_eq!(choose_starter_engine(&none, false).ok().flatten(), None);
        let codex_only = vec![
            avail(EngineKind::ClaudeCode, false, false),
            avail(EngineKind::Codex, true, false),
        ];
        assert_eq!(
            choose_starter_engine(&codex_only, false).ok().flatten(),
            Some(StarterEngine::Cli(EngineKind::Codex))
        );
    }

    #[test]
    fn engine_answers_parse_numbers_and_names() {
        let options = starter_options(&[
            avail(EngineKind::ClaudeCode, true, true),
            avail(EngineKind::Codex, true, true),
            avail(EngineKind::Antigravity, true, true),
        ]);
        assert_eq!(parse_engine_choice("2", &options), Some(1));
        assert_eq!(parse_engine_choice("0", &options), None);
        assert_eq!(parse_engine_choice("claude", &options), Some(0));
        assert_eq!(parse_engine_choice("agy", &options), Some(2));
        assert_eq!(parse_engine_choice("endpoint", &options), Some(3));
        assert_eq!(parse_engine_choice("nope", &options), None);
    }
}
