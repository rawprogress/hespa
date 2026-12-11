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
}
