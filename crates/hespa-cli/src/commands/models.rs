use super::*;

#[derive(Debug, Subcommand)]
pub enum ModelsAction {
    /// List every model of an OpenAI-compatible endpoint (`GET {base_url}/models`), sorted,
    /// with the capability hints the endpoint reports (context, tool calling, vision).
    List {
        /// Endpoint base URL, e.g. `https://api.venice.ai/api/v1` or `http://localhost:11434/v1`.
        #[arg(long)]
        base_url: Option<String>,

        /// Variable holding the API key (read here, else by the daemon from its
        /// environment or `<data_dir>/secrets.env`).
        #[arg(long, conflicts_with = "api_key_stdin")]
        api_key_env: Option<String>,

        /// Read the API key from stdin (hidden prompt on a terminal).
        #[arg(long)]
        api_key_stdin: bool,

        /// Use the endpoint and stored key of this endpoint bot (name or id).
        #[arg(long)]
        bot: Option<String>,

        /// Only models whose id, name or owner contain all of these words.
        #[arg(long)]
        search: Option<String>,

        /// Fetch a fresh list instead of the daemon's short-lived cache.
        #[arg(long)]
        refresh: bool,
    },
}

pub async fn run_models_command(url: &str, action: ModelsAction, json_output: bool) -> Result<()> {
    let ModelsAction::List {
        base_url,
        api_key_env,
        api_key_stdin,
        bot,
        search,
        refresh,
    } = action;
    if base_url.is_none() && bot.is_none() {
        bail!("pass `--base-url <URL>` or `--bot <endpoint bot>`");
    }
    let api_key = if api_key_stdin {
        Some(read_api_key()?)
    } else {
        api_key_env
            .as_deref()
            .and_then(|var| std::env::var(var.trim()).ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .map(SecretString::new)
    };
    let mut ws = connect_and_hello(url).await?;
    let bot_id = match bot.as_deref() {
        Some(name) => Some(find_bot_by_name_or_id(&mut ws, name).await?.id),
        None => None,
    };
    send_frame(
        &mut ws,
        &ClientFrame::ListEndpointModels {
            base_url,
            api_key_env: if api_key.is_some() { None } else { api_key_env },
            api_key,
            bot_id,
            refresh,
        },
    )
    .await?;
    let (base_url, models, error) = loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::EndpointModels {
                base_url,
                models,
                error,
                ..
            } => break (base_url, models, error),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    if let Some(err) = error {
        bail!("{err}");
    }
    let models: Vec<_> = match search.as_deref() {
        Some(q) => models.into_iter().filter(|m| m.matches(q)).collect(),
        None => models,
    };
    if json_output {
        println!("{}", serde_json::to_string_pretty(&models)?);
        return Ok(());
    }
    print!("{}", models_table(&base_url, &models));
    Ok(())
}

/// Human-readable model table with a summary line.
pub(crate) fn models_table(base_url: &str, models: &[hespa_proto::EndpointModelInfo]) -> String {
    if models.is_empty() {
        return format!("{base_url}: no models.\n");
    }
    let id_width = models
        .iter()
        .map(|m| m.id.len())
        .max()
        .unwrap_or(0)
        .clamp(8, 48);
    let mut out = String::new();
    for m in models {
        let name = m.name.as_deref().unwrap_or("");
        let hint = m.capability_hint();
        let flag = if m.lacks_tools() { "!" } else { " " };
        out.push_str(&format!(
            "{flag} {:<id_width$}  {:<28}  {hint}\n",
            m.id, name
        ));
    }
    let no_tools = models.iter().filter(|m| m.lacks_tools()).count();
    out.push_str(&format!("{} models at {base_url}", models.len()));
    if no_tools > 0 {
        out.push_str(&format!(
            " · {no_tools} marked `!` without tool calling (agent bots need tools)"
        ));
    }
    out.push('\n');
    out
}

/// Reachability of one endpoint bot, as `hespa doctor` reports it.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct EndpointBotCheck {
    pub name: String,
    pub base_url: String,
    pub model: Option<String>,
    pub models: usize,
    /// Whether the bot's model is in the endpoint's list (`None` without a model).
    pub model_listed: Option<bool>,
    /// The bot's model is reported without tool calling.
    pub model_lacks_tools: bool,
    pub error: Option<String>,
}

/// Lists the models of every endpoint bot through the running daemon (stored keys stay
/// in the daemon).
pub(crate) async fn check_endpoint_bots(url: &str) -> Result<Vec<EndpointBotCheck>> {
    let mut ws = connect_and_hello(url).await?;
    send_frame(&mut ws, &ClientFrame::ListBots).await?;
    let bots = loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::Bots { bots } => break bots,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    let mut out = Vec::new();
    for bot in bots {
        let Some(endpoint) = bot.openai_endpoint() else {
            continue;
        };
        let base_url = endpoint.base_url.to_owned();
        send_frame(
            &mut ws,
            &ClientFrame::ListEndpointModels {
                base_url: None,
                api_key: None,
                api_key_env: None,
                bot_id: Some(bot.id),
                refresh: true,
            },
        )
        .await?;
        let (models, error) = loop {
            match recv_frame(&mut ws).await? {
                ServerFrame::EndpointModels {
                    bot_id: Some(id),
                    models,
                    error,
                    ..
                } if id == bot.id => break (models, error),
                ServerFrame::Error { message, .. } => break (Vec::new(), Some(message)),
                _ => {}
            }
        };
        let listed = bot
            .model
            .as_deref()
            .map(|m| models.iter().find(|info| info.id == m));
        out.push(EndpointBotCheck {
            name: bot.name.clone(),
            base_url,
            model: bot.model.clone(),
            models: models.len(),
            model_listed: if error.is_some() {
                None
            } else {
                listed.map(|found| found.is_some())
            },
            model_lacks_tools: listed.flatten().is_some_and(|m| m.lacks_tools()),
            error,
        });
    }
    Ok(out)
}

/// One `hespa doctor` line for an endpoint bot.
pub(crate) fn format_endpoint_check(check: &EndpointBotCheck) -> String {
    let host = hespa_proto::endpoint_host(&check.base_url);
    if let Some(err) = &check.error {
        return format!("  {:<16} {host}: unreachable: {err}", check.name);
    }
    let model = match (&check.model, check.model_listed) {
        (None, _) => " · no model set".to_owned(),
        (Some(m), Some(false)) => format!(" · model `{m}` is not listed by the endpoint"),
        (Some(m), _) if check.model_lacks_tools => {
            format!(" · model `{m}` has no tool calling")
        }
        (Some(m), _) => format!(" · model `{m}`"),
    };
    format!(
        "  {:<16} {host}: reachable, {} models{model}",
        check.name, check.models
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_marks_models_without_tools() {
        let mut a = hespa_proto::EndpointModelInfo::new("alpha");
        a.supports_tools = Some(false);
        let mut b = hespa_proto::EndpointModelInfo::new("beta");
        b.supports_tools = Some(true);
        b.context_length = Some(131_072);
        let table = models_table("https://x/v1", &[a, b]);
        assert!(table.contains("! alpha"));
        assert!(table.contains("131k ctx · tools"));
        assert!(table.contains("2 models at https://x/v1 · 1 marked `!`"));
    }

    #[test]
    fn doctor_lines_report_reachability_and_model_problems() {
        let mut check = EndpointBotCheck {
            name: "venice".to_owned(),
            base_url: "https://api.example.com/v1".to_owned(),
            model: Some("coder".to_owned()),
            models: 138,
            model_listed: Some(true),
            model_lacks_tools: false,
            error: None,
        };
        assert!(format_endpoint_check(&check).contains("api.example.com: reachable, 138 models"));
        check.model_lacks_tools = true;
        assert!(format_endpoint_check(&check).contains("has no tool calling"));
        check.model_listed = Some(false);
        assert!(format_endpoint_check(&check).contains("not listed"));
        check.error = Some("connection refused".to_owned());
        assert!(format_endpoint_check(&check).contains("unreachable: connection refused"));
    }
}
