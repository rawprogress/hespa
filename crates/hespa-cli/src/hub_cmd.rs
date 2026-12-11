//! `hespa hub …`: send `@bot@host` messages through the hub, see peers, their unread
//! Inbox items and channel bridge claims, and manage peer tokens.

use std::time::Duration;

use anyhow::{Result, bail};
use chrono::{Local, Utc};
use clap::Subcommand;
use hespa_proto::{
    BridgeState, ClientFrame, HubOverview, HubRequest, HubRequestStatus, HubTarget, PeerScope,
    PeerTokenInfo, ServerFrame,
};
use uuid::Uuid;

use crate::client::{WsStream, connect_and_hello, recv_frame, send_frame};

#[derive(Debug, Subcommand)]
pub enum HubAction {
    /// Peers, `@bot@host` requests, unread remote Inbox items, bridge claims and peer
    /// tokens (default).
    Status {
        /// Do not contact peers (only this daemon's requests, bridges and tokens).
        #[arg(long)]
        local: bool,
    },
    /// Send a message to a bot on a peer: `hespa hub send coder@mini "run the benchmarks"`.
    Send {
        /// `bot@host` (a leading `@` is fine).
        target: String,
        /// The message (several words are joined with spaces).
        #[arg(required = true, num_args = 1..)]
        message: Vec<String>,
        /// Wait for the reply and print it.
        #[arg(long)]
        wait: bool,
        /// Give up waiting after this many seconds (the request stays open).
        #[arg(long, default_value_t = 900)]
        timeout: u64,
    },
    /// Give up on an open request (id or id prefix from `hespa hub`). The peer may still
    /// finish a turn it already started; its reply is no longer fetched.
    Cancel {
        /// Request id (the first characters are enough).
        id: String,
    },
    /// Peer tokens: restricted credentials for other Hespa daemons.
    #[command(subcommand)]
    Token(TokenAction),
}

#[derive(Debug, Subcommand)]
pub enum TokenAction {
    /// List peer tokens.
    List,
    /// Create a peer token for the peer `name` (the secret is printed once).
    Create {
        /// Who uses the token, usually the peer's host name.
        name: String,
        /// Scopes: `read` (bots, sessions, Needs-You, Inbox, bridge claims) and `message`
        /// (`@bot@host` messages). Shell, permission answers and configuration are never
        /// grantable.
        #[arg(long, default_value = "read,message")]
        scope: String,
    },
    /// Revoke a peer token by id (see `hespa hub token list`), or all with `--all`.
    Revoke {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        id: Option<String>,
        #[arg(long)]
        all: bool,
    },
}

async fn fetch_overview(ws: &mut WsStream, include_remote: bool) -> Result<HubOverview> {
    send_frame(ws, &ClientFrame::HubOverview { include_remote }).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::HubOverview { overview } => return Ok(overview),
            ServerFrame::Error { code, message } if code == "invalid_frame" => {
                bail!("the daemon does not support the hub yet (update and restart it): {message}")
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

fn ago(ts: chrono::DateTime<Utc>) -> String {
    let secs = (Utc::now() - ts).num_seconds().max(0);
    match secs {
        0..60 => "now".to_owned(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86_400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// Plain-text rendering of the hub overview.
pub fn render_overview(hub: &HubOverview) -> String {
    let mut out = Vec::new();
    out.push(format!("Hub on {}", hub.host_name));
    out.push(String::new());
    out.push("PEERS".to_owned());
    if hub.hosts.is_empty() {
        out.push("  none (register one with `hespa host add <name> <ws-url>`)".to_owned());
    }
    for host in &hub.hosts {
        if host.connected {
            out.push(format!(
                "  ● {:<14} bots: {}  · {} unread",
                host.name,
                if host.bots.is_empty() {
                    "none".to_owned()
                } else {
                    host.bots.join(", ")
                },
                host.inbox_unread
            ));
        } else {
            out.push(format!(
                "  ○ {:<14} {}",
                host.name,
                host.error.as_deref().unwrap_or("not checked")
            ));
        }
    }
    out.push(String::new());
    out.push("REQUESTS".to_owned());
    if hub.requests.is_empty() {
        out.push("  none (send one with `hespa hub send bot@host <message>`)".to_owned());
    }
    for req in &hub.requests {
        out.push(format!(
            "  {:<8} {:<8} @{:<20} {:<10} {}",
            short(req.correlation_id),
            req.status.as_str(),
            req.target(),
            ago(req.created_at),
            one_line(&req.text, 50)
        ));
        if let Some(reply) = req.reply.as_deref() {
            out.push(format!("           ↳ {}", one_line(reply, 90)));
        } else if let Some(err) = req.error.as_deref() {
            out.push(format!("           ↳ failed: {}", one_line(err, 90)));
        }
    }
    if !hub.inbox.is_empty() {
        out.push(String::new());
        out.push("REMOTE INBOX (unread)".to_owned());
        for item in &hub.inbox {
            out.push(format!(
                "  {:<14} {:<10} {} — {}",
                item.host,
                ago(item.item.created_at),
                one_line(&item.item.title, 40),
                one_line(&item.item.summary, 60)
            ));
        }
    }
    if !hub.bridges.is_empty() {
        out.push(String::new());
        out.push("CHANNEL BRIDGES".to_owned());
        let conflicts = hub.bridge_conflicts();
        for claim in &hub.bridges {
            let state = match (claim.state, claim.owner.as_deref()) {
                (BridgeState::Running, _) => "running".to_owned(),
                (BridgeState::Standby, Some(owner)) => format!("standby ({owner} runs it)"),
                (BridgeState::Standby, None) => "standby".to_owned(),
            };
            let conflict = conflicts
                .iter()
                .any(|c| c.host == claim.host && c.fingerprint == claim.fingerprint);
            out.push(format!(
                "  {:<9} {:<17} {:<14} {state}{}",
                claim.channel.as_str(),
                claim.fingerprint,
                claim.host,
                if conflict { "  CONFLICT" } else { "" }
            ));
        }
    }
    out.push(String::new());
    out.push("PEER TOKENS".to_owned());
    out.extend(render_tokens(&hub.tokens));
    out.join("\n")
}

fn render_tokens(tokens: &[PeerTokenInfo]) -> Vec<String> {
    if tokens.is_empty() {
        return vec!["  none (create one with `hespa hub token create <peer>`)".to_owned()];
    }
    tokens
        .iter()
        .map(|t| {
            format!(
                "  {:<10} {:<16} {:<15} created {}  {}",
                t.id,
                t.name,
                PeerScope::join(&t.scopes),
                t.created_at.with_timezone(&Local).format("%Y-%m-%d"),
                t.last_used_at
                    .map_or_else(|| "never used".to_owned(), |at| format!("used {}", ago(at)))
            )
        })
        .collect()
}

/// The one listed request whose id starts with `prefix`.
fn resolve_request_id(requests: &[HubRequest], prefix: &str) -> Result<Uuid> {
    let prefix = prefix.trim().to_ascii_lowercase();
    if prefix.is_empty() {
        bail!("give the request id shown by `hespa hub`");
    }
    let mut matches = requests
        .iter()
        .filter(|r| r.correlation_id.to_string().starts_with(&prefix));
    match (matches.next(), matches.next()) {
        (Some(req), None) => Ok(req.correlation_id),
        (Some(_), Some(_)) => bail!("`{prefix}` matches several requests; give more characters"),
        (None, _) => bail!("no recent hub request starts with `{prefix}` (see `hespa hub`)"),
    }
}

fn short(id: Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

/// `hespa hub …`.
pub async fn run_hub(ws_url: &str, action: Option<HubAction>, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(ws_url).await?;
    match action.unwrap_or(HubAction::Status { local: false }) {
        HubAction::Status { local } => {
            let hub = fetch_overview(&mut ws, !local).await?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&hub)?);
            } else {
                println!("{}", render_overview(&hub));
            }
        }
        HubAction::Send {
            target,
            message,
            wait,
            timeout,
        } => {
            let Some(parsed) = HubTarget::parse(&target) else {
                bail!("`{target}` is not a hub address; use bot@host (e.g. coder@mini)");
            };
            let text = message.join(" ");
            send_frame(
                &mut ws,
                &ClientFrame::HubSend {
                    target: parsed.to_string(),
                    text,
                    origin: None,
                },
            )
            .await?;
            let request = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::HubRequestUpdated { request } => break request,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            let request = if wait {
                wait_for_reply(&mut ws, request, Duration::from_secs(timeout)).await?
            } else {
                request
            };
            print_request(&request, json_output, wait)?;
        }
        HubAction::Cancel { id } => {
            let correlation_id = match Uuid::parse_str(id.trim()) {
                Ok(id) => id,
                Err(_) => {
                    let hub = fetch_overview(&mut ws, false).await?;
                    resolve_request_id(&hub.requests, &id)?
                }
            };
            send_frame(&mut ws, &ClientFrame::HubCancel { correlation_id }).await?;
            let request = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::HubRequestUpdated { request }
                        if request.correlation_id == correlation_id =>
                    {
                        break request;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&request)?);
            } else {
                println!("Cancelled the request to @{}.", request.target());
            }
        }
        HubAction::Token(TokenAction::List) => {
            send_frame(&mut ws, &ClientFrame::ListPeerTokens).await?;
            let tokens = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::PeerTokens { tokens } => break tokens,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&tokens)?);
            } else {
                println!("{}", render_tokens(&tokens).join("\n"));
            }
        }
        HubAction::Token(TokenAction::Create { name, scope }) => {
            let scopes = PeerScope::parse_list(&scope).map_err(anyhow::Error::msg)?;
            send_frame(&mut ws, &ClientFrame::CreatePeerToken { name, scopes }).await?;
            let (token, secret) = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::PeerTokenCreated { token, secret } => break (token, secret),
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "token": token,
                        "secret": secret,
                    }))?
                );
            } else {
                println!(
                    "Peer token {} for {} ({}). The secret is shown once:\n\n  {secret}\n",
                    token.id,
                    token.name,
                    PeerScope::join(&token.scopes)
                );
                println!(
                    "On {name}: export it as an env var (e.g. HUB_TOKEN) and run\n  \
                     hespa host auth <this-host> --token-env HUB_TOKEN",
                    name = token.name
                );
            }
        }
        HubAction::Token(TokenAction::Revoke { id, all }) => {
            let id = if all {
                "all".to_owned()
            } else {
                id.unwrap_or_default()
            };
            send_frame(&mut ws, &ClientFrame::RevokePeerToken { id: id.clone() }).await?;
            let tokens = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::PeerTokens { tokens } => break tokens,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&tokens)?);
            } else {
                println!(
                    "Revoked {}; open connections with it close within seconds.",
                    if all { "every peer token" } else { &id }
                );
            }
        }
    }
    Ok(())
}

async fn wait_for_reply(
    ws: &mut WsStream,
    request: HubRequest,
    timeout: Duration,
) -> Result<HubRequest> {
    if request.status.is_final() {
        return Ok(request);
    }
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let hub = fetch_overview(ws, false).await?;
        if let Some(current) = hub
            .requests
            .into_iter()
            .find(|r| r.correlation_id == request.correlation_id)
            && current.status.is_final()
        {
            return Ok(current);
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "no reply from @{} within {}s; the request stays open (see `hespa hub status`)",
                request.target(),
                timeout.as_secs()
            );
        }
    }
}

fn print_request(request: &HubRequest, json_output: bool, waited: bool) -> Result<()> {
    if json_output {
        println!("{}", serde_json::to_string_pretty(request)?);
        return Ok(());
    }
    match (request.status, waited) {
        (HubRequestStatus::Done, _) => {
            println!("{}", request.reply.as_deref().unwrap_or("").trim());
        }
        (HubRequestStatus::Failed, _) => bail!(
            "@{} failed: {}",
            request.target(),
            request.error.as_deref().unwrap_or("unknown error")
        ),
        _ => println!(
            "Sent to @{} (request {}). The reply shows up in `hespa hub status`, the TUI \
             and the Web PWA; add --wait to wait for it here.",
            request.target(),
            short(request.correlation_id)
        ),
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use hespa_proto::{BridgeClaim, ChannelKind, HubHostStatus};

    #[test]
    fn cancel_ids_resolve_by_unique_prefix() {
        let now = Utc::now();
        let req = |id: &str| HubRequest {
            correlation_id: Uuid::parse_str(id).unwrap(),
            host: "mini".to_owned(),
            bot: "coder".to_owned(),
            text: "hi".to_owned(),
            origin: None,
            status: HubRequestStatus::Queued,
            reply: None,
            error: None,
            delivered: false,
            created_at: now,
            updated_at: now,
        };
        let requests = vec![
            req("aa11aaaa-0000-4000-8000-000000000001"),
            req("aa22aaaa-0000-4000-8000-000000000002"),
        ];
        assert_eq!(
            resolve_request_id(&requests, "AA2").unwrap(),
            requests[1].correlation_id
        );
        assert!(resolve_request_id(&requests, "aa").is_err());
        assert!(resolve_request_id(&requests, "bb").is_err());
        assert!(resolve_request_id(&requests, " ").is_err());
    }

    #[test]
    fn overview_lists_peers_requests_bridges_and_tokens() {
        let now = Utc::now();
        let hub = HubOverview {
            host_name: "laptop".to_owned(),
            hosts: vec![HubHostStatus {
                name: "mini".to_owned(),
                connected: true,
                error: None,
                bots: vec!["coder".to_owned()],
                inbox_unread: 2,
            }],
            requests: vec![HubRequest {
                correlation_id: Uuid::new_v4(),
                host: "mini".to_owned(),
                bot: "coder".to_owned(),
                text: "run\nthe benchmarks".to_owned(),
                origin: None,
                status: HubRequestStatus::Done,
                reply: Some("all green".to_owned()),
                error: None,
                delivered: true,
                created_at: now,
                updated_at: now,
            }],
            inbox: Vec::new(),
            bridges: vec![
                BridgeClaim {
                    channel: ChannelKind::Telegram,
                    fingerprint: "abcd".to_owned(),
                    host: "laptop".to_owned(),
                    state: BridgeState::Running,
                    owner: None,
                    since: now,
                },
                BridgeClaim {
                    channel: ChannelKind::Telegram,
                    fingerprint: "abcd".to_owned(),
                    host: "mini".to_owned(),
                    state: BridgeState::Running,
                    owner: None,
                    since: now,
                },
            ],
            tokens: Vec::new(),
        };
        let text = render_overview(&hub);
        assert!(text.contains("● mini"), "{text}");
        assert!(text.contains("@coder@mini"), "{text}");
        assert!(text.contains("run the benchmarks"), "{text}");
        assert!(text.contains("↳ all green"), "{text}");
        assert!(text.contains("CONFLICT"), "{text}");
        assert!(text.contains("hespa hub token create"), "{text}");
    }
}
