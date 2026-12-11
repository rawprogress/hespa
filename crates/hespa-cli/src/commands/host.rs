use super::*;

#[derive(Debug, Subcommand)]
pub enum HostAction {
    List,
    Live,
    Add {
        name: String,
        ws_url: String,
        #[arg(long)]
        tailscale_name: Option<String>,
    },
    Remove {
        /// Host name or UUID.
        host: String,
    },
    Send {
        host: String,
        bot: String,
        message: String,
    },
    /// Configure or clear Bearer auth token env var for a remote Tailscale host.
    Auth {
        /// Host name or UUID.
        host: String,

        /// Environment variable holding the remote daemon Bearer token.
        #[arg(long, conflicts_with = "clear")]
        token_env: Option<String>,

        /// Clear the configured auth token env var for this host.
        #[arg(long, conflicts_with = "token_env")]
        clear: bool,
    },
}

pub async fn run_host_command(url: &str, action: HostAction) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        HostAction::List => {
            send_frame(&mut ws, &ClientFrame::ListHosts).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Hosts { hosts } => {
                    if hosts.is_empty() {
                        println!("No remote Tailscale hosts registered.");
                    } else {
                        for h in hosts {
                            let auth = h
                                .auth_token_env
                                .as_deref()
                                .map(|env| format!(" auth=${env}"))
                                .unwrap_or_default();
                            println!(
                                "{} {:<16} {} {}{auth}",
                                h.id,
                                h.name,
                                h.ws_url,
                                h.tailscale_name.as_deref().unwrap_or("")
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Live => {
            send_frame(&mut ws, &ClientFrame::ListRemoteBots).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::RemoteBots { hosts } => {
                    if hosts.is_empty() {
                        println!("No remote Tailscale hosts registered.");
                    } else {
                        for r in hosts {
                            let status = match (&r.error, r.connected) {
                                (_, true) => "connected".to_owned(),
                                (Some(err), false) => format!("offline: {err}"),
                                (None, false) => "offline".to_owned(),
                            };
                            println!("{} [{}] ({})", r.host.name, status, r.host.ws_url);
                            for b in r.bots {
                                println!("  - {} ({})", b.name, b.engine.as_str());
                            }
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Add {
            name,
            ws_url,
            tailscale_name,
        } => {
            send_frame(
                &mut ws,
                &ClientFrame::AddHost {
                    name: name.clone(),
                    ws_url,
                    tailscale_name,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Hosts { hosts } => {
                    println!("Registered host `{name}` ({} total hosts).", hosts.len());
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Remove { host } => {
            send_frame(&mut ws, &ClientFrame::ListHosts).await?;
            let hosts = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Hosts { hosts } => break hosts,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            let parsed_id = Uuid::parse_str(&host).ok();
            let target = hosts
                .into_iter()
                .find(|h| h.name == host || parsed_id.is_some_and(|id| h.id == id))
                .with_context(|| format!("remote host `{host}` not found"))?;
            send_frame(&mut ws, &ClientFrame::RemoveHost { host_id: target.id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Hosts { .. } => println!("Removed host `{}`.", target.name),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Send { host, bot, message } => {
            send_frame(
                &mut ws,
                &ClientFrame::SendRemoteMessage {
                    host_name: host.clone(),
                    bot_name: bot.clone(),
                    text: message,
                },
            )
            .await?;
            crate::client::recv_ack(&mut ws).await?;
            println!("Delivered message to {host}/{bot}.");
        }
        HostAction::Auth {
            host,
            token_env,
            clear,
        } => {
            if !clear && token_env.is_none() {
                bail!("specify either `--token-env <VAR>` or `--clear`");
            }
            send_frame(&mut ws, &ClientFrame::ListHosts).await?;
            let hosts = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Hosts { hosts } => break hosts,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            let parsed_id = Uuid::parse_str(&host).ok();
            let target = hosts
                .into_iter()
                .find(|h| h.name == host || parsed_id.is_some_and(|id| h.id == id))
                .with_context(|| format!("remote host `{host}` not found"))?;

            let auth_token_env = if clear { None } else { token_env };
            send_frame(
                &mut ws,
                &ClientFrame::SetHostAuth {
                    host_id: target.id,
                    auth_token_env: auth_token_env.clone(),
                },
            )
            .await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::HostAuthUpdated { .. })
                })
                .await?
                {
                    ServerFrame::HostAuthUpdated {
                        host_id,
                        auth_token_env: saved,
                    } if host_id == target.id => {
                        match saved {
                            Some(var) => println!(
                                "Configured Bearer auth env `{var}` for host `{}`.",
                                target.name
                            ),
                            None => println!("Cleared Bearer auth for host `{}`.", target.name),
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
