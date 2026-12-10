//! Cross-channel identity links (`/identity`, `Modal::Identities`).

use hespa_proto::{ChannelKind, IdentityGroup, IdentityRef, link_into, unlink_from};
use uuid::Uuid;

use super::{AppState, Modal};

/// What `/identity <arg>` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityCommand {
    /// Open the identity links dialog.
    Open,
    Link(Vec<IdentityRef>),
    Unlink(IdentityRef),
}

/// Usage hint for `/identity`.
pub const IDENTITY_USAGE: &str =
    "Usage: /identity [link telegram:123 slack:U0123 …|unlink telegram:123]";

/// Parses the argument of `/identity`.
pub fn parse_identity_arg(arg: &str) -> Result<IdentityCommand, String> {
    let mut words = arg.split_whitespace();
    match words.next().map(str::to_ascii_lowercase).as_deref() {
        None | Some("list" | "ls") => Ok(IdentityCommand::Open),
        Some("link") => {
            let ids = words
                .map(IdentityRef::parse)
                .collect::<Result<Vec<_>, _>>()?;
            if ids.len() < 2 {
                return Err(IDENTITY_USAGE.to_owned());
            }
            Ok(IdentityCommand::Link(ids))
        }
        Some("unlink") => {
            let (Some(id), None) = (words.next(), words.next()) else {
                return Err(IDENTITY_USAGE.to_owned());
            };
            Ok(IdentityCommand::Unlink(IdentityRef::parse(id)?))
        }
        Some(_) => Err(IDENTITY_USAGE.to_owned()),
    }
}

impl AppState {
    /// Every linked identity in display order: (group index, identity).
    pub fn identity_rows(&self) -> Vec<(usize, IdentityRef)> {
        self.identity_groups
            .iter()
            .enumerate()
            .flat_map(|(gi, g)| g.identities.iter().cloned().map(move |i| (gi, i)))
            .collect()
    }

    /// Identity selected in `Modal::Identities`.
    pub fn selected_identity(&self) -> Option<IdentityRef> {
        let Modal::Identities { selected } = &self.modal else {
            return None;
        };
        self.identity_rows()
            .into_iter()
            .nth(*selected)
            .map(|(_, i)| i)
    }

    pub fn open_identities(&mut self) {
        self.modal = Modal::Identities { selected: 0 };
    }

    /// Keeps the dialog selection inside the list after the links changed.
    pub(super) fn clamp_identity_selection(&mut self) {
        let len = self.identity_rows().len();
        if let Modal::Identities { selected } = &mut self.modal {
            *selected = (*selected).min(len.saturating_sub(1));
        }
    }

    /// Demo mode: links identities locally.
    pub fn demo_link_identities(&mut self, ids: &[IdentityRef]) -> Result<(), String> {
        link_into(&mut self.identity_groups, ids, Uuid::new_v4())?;
        self.clamp_identity_selection();
        Ok(())
    }

    /// Demo mode: unlinks an identity locally.
    pub fn demo_unlink_identity(&mut self, id: &IdentityRef) -> bool {
        let removed = unlink_from(&mut self.identity_groups, id);
        self.clamp_identity_selection();
        removed
    }

    pub(super) fn demo_identity_groups() -> Vec<IdentityGroup> {
        vec![IdentityGroup {
            id: Uuid::from_u128(0x1d),
            identities: vec![
                IdentityRef::new(ChannelKind::Telegram, "123456789"),
                IdentityRef::new(ChannelKind::Discord, "987654321098765432"),
                IdentityRef::new(ChannelKind::Slack, "U0123ABCD"),
            ],
        }]
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_identity_commands() {
        assert_eq!(parse_identity_arg(""), Ok(IdentityCommand::Open));
        assert_eq!(parse_identity_arg("list"), Ok(IdentityCommand::Open));
        assert_eq!(
            parse_identity_arg("link tg:1 slack:U2"),
            Ok(IdentityCommand::Link(vec![
                IdentityRef::new(ChannelKind::Telegram, "1"),
                IdentityRef::new(ChannelKind::Slack, "U2"),
            ]))
        );
        assert!(parse_identity_arg("link tg:1").is_err());
        assert!(parse_identity_arg("link tg:1 irc:2").is_err());
        assert_eq!(
            parse_identity_arg("unlink discord:5"),
            Ok(IdentityCommand::Unlink(IdentityRef::new(
                ChannelKind::Discord,
                "5"
            )))
        );
        assert!(parse_identity_arg("unlink").is_err());
        assert!(parse_identity_arg("frobnicate").is_err());
    }

    #[test]
    fn demo_identity_links_round_trip() {
        let mut state = AppState::new(
            crate::theme::Theme::neutral(),
            true,
            std::path::PathBuf::from("/tmp/bots"),
        );
        assert_eq!(state.identity_rows().len(), 3);
        state.open_identities();
        state.modal = Modal::Identities { selected: 2 };
        let slack = state.selected_identity().unwrap();
        assert_eq!(slack.channel, ChannelKind::Slack);
        assert!(state.demo_unlink_identity(&slack));
        // Selection follows the shorter list.
        assert_eq!(state.modal, Modal::Identities { selected: 1 });
        state
            .demo_link_identities(&[slack, IdentityRef::new(ChannelKind::Telegram, "123456789")])
            .unwrap();
        assert_eq!(state.identity_rows().len(), 3);
    }
}
