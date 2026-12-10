//! `hespa identity list|link|unlink`: cross-channel identity links.

use anyhow::{Result, bail};
use clap::Subcommand;
use hespa_proto::{ClientFrame, IdentityGroup, IdentityRef, ServerFrame};

use crate::client::{connect_and_hello, recv_frame, send_frame};

#[derive(Debug, Subcommand)]
pub enum IdentityAction {
    /// List linked identities.
    List,
    /// Link chat identities of one person (`telegram:123 slack:U0123 discord:456`).
    /// Linked identities share the routed session; replies go to the chat used last.
    Link {
        /// Two or more `channel:id` identities (user id, or a chat/channel id).
        #[arg(required = true, num_args = 2..)]
        identities: Vec<String>,
    },
    /// Remove one identity from its link group.
    Unlink {
        /// `channel:id`, e.g. `slack:U0123`.
        identity: String,
    },
}

fn parse_all(raw: &[String]) -> Result<Vec<IdentityRef>> {
    raw.iter()
        .map(|r| IdentityRef::parse(r).map_err(anyhow::Error::msg))
        .collect()
}

/// Human-readable link list.
pub fn format_groups(groups: &[IdentityGroup]) -> String {
    if groups.is_empty() {
        return "No linked identities. Link one person's chats with \
                `hespa identity link telegram:123 slack:U0123`."
            .to_owned();
    }
    groups
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let ids: Vec<String> = g.identities.iter().map(ToString::to_string).collect();
            format!("Person {}: {}", i + 1, ids.join("  "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs `hespa identity …` against the daemon.
pub async fn run(ws_url: &str, action: IdentityAction, json_output: bool) -> Result<()> {
    let frame = match &action {
        IdentityAction::List => ClientFrame::ListIdentityLinks,
        IdentityAction::Link { identities } => ClientFrame::LinkIdentities {
            identities: parse_all(identities)?,
        },
        IdentityAction::Unlink { identity } => ClientFrame::UnlinkIdentity {
            identity: IdentityRef::parse(identity).map_err(anyhow::Error::msg)?,
        },
    };
    let mut ws = connect_and_hello(ws_url).await?;
    send_frame(&mut ws, &frame).await?;
    let groups = loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::IdentityLinks { groups } => break groups,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    if json_output {
        println!("{}", serde_json::to_string_pretty(&groups)?);
        return Ok(());
    }
    match action {
        IdentityAction::Link { .. } => println!("Linked.\n{}", format_groups(&groups)),
        IdentityAction::Unlink { identity } => {
            println!("Unlinked {identity}.\n{}", format_groups(&groups));
        }
        IdentityAction::List => println!("{}", format_groups(&groups)),
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use hespa_proto::ChannelKind;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn formats_groups_and_rejects_bad_identities() {
        assert!(format_groups(&[]).starts_with("No linked identities"));
        let g = IdentityGroup {
            id: Uuid::nil(),
            identities: vec![
                IdentityRef::new(ChannelKind::Telegram, "1"),
                IdentityRef::new(ChannelKind::Slack, "U2"),
            ],
        };
        assert_eq!(format_groups(&[g]), "Person 1: telegram:1  slack:U2");
        assert!(parse_all(&["tg:1".to_owned(), "irc:2".to_owned()]).is_err());
    }
}
