//! Cross-channel identity links: one person on Telegram, Discord and Slack.
//!
//! Linked identities share the routed session (switching threads in one chat switches the
//! others) and replies go to the surface the person used last.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ChannelKind;

/// One chat identity such as `telegram:123456789`, `discord:1234…` or `slack:U0123ABCD`.
/// The id is the platform user id (or, for a single chat, its chat/channel id).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct IdentityRef {
    pub channel: ChannelKind,
    pub external_id: String,
}

impl IdentityRef {
    pub fn new(channel: ChannelKind, external_id: impl Into<String>) -> Self {
        Self {
            channel,
            external_id: external_id.into(),
        }
    }

    /// Parses `channel:id` (`tg:` and `dc:` are accepted as short forms).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let (channel, id) = raw.split_once(':').ok_or_else(|| {
            format!("`{raw}` is not `channel:id` (e.g. telegram:123, slack:U0123)")
        })?;
        // Linking covers the bridges with shared thread routing (Telegram, Discord, Slack).
        let channel = ChannelKind::from_str_loose(channel)
            .filter(|c| {
                matches!(
                    c,
                    ChannelKind::Telegram | ChannelKind::Discord | ChannelKind::Slack
                )
            })
            .ok_or_else(|| format!("unknown channel `{channel}` (telegram, discord or slack)"))?;
        let id = id.trim();
        if id.is_empty() || id.len() > 64 || id.chars().any(|c| c.is_whitespace() || c == ':') {
            return Err(format!("invalid {} id `{id}`", channel.as_str()));
        }
        Ok(Self::new(channel, id))
    }

    /// `channel:id`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.channel.as_str(), self.external_id)
    }
}

impl std::fmt::Display for IdentityRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.channel.as_str(), self.external_id)
    }
}

/// A set of linked identities (always at least two).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct IdentityGroup {
    pub id: Uuid,
    pub identities: Vec<IdentityRef>,
}

/// Applies a link to an in-memory group list with the daemon's semantics: groups of the
/// given identities are merged (the first existing group keeps its id, otherwise `new_id`).
/// Used by offline/demo clients; the daemon stores links in SQLite.
pub fn link_into(
    groups: &mut Vec<IdentityGroup>,
    identities: &[IdentityRef],
    new_id: Uuid,
) -> Result<(), String> {
    let mut wanted: Vec<IdentityRef> = identities.to_vec();
    wanted.sort();
    wanted.dedup();
    if wanted.len() < 2 {
        return Err(
            "link at least two different identities (e.g. telegram:123 slack:U0123)".to_owned(),
        );
    }
    let mut target_id = None;
    let mut members = wanted;
    groups.retain(|g| {
        if g.identities.iter().any(|i| members.contains(i)) {
            target_id.get_or_insert(g.id);
            members.extend(g.identities.iter().cloned());
            false
        } else {
            true
        }
    });
    members.sort();
    members.dedup();
    groups.push(IdentityGroup {
        id: target_id.unwrap_or(new_id),
        identities: members,
    });
    groups.sort_by(|a, b| a.identities.first().cmp(&b.identities.first()));
    Ok(())
}

/// Removes `identity` from its group; a group left with one member is dropped.
/// Returns `false` when the identity was not linked.
pub fn unlink_from(groups: &mut Vec<IdentityGroup>, identity: &IdentityRef) -> bool {
    let mut removed = false;
    for g in groups.iter_mut() {
        let before = g.identities.len();
        g.identities.retain(|i| i != identity);
        removed |= g.identities.len() != before;
    }
    groups.retain(|g| g.identities.len() > 1);
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_identity_refs() {
        assert_eq!(
            IdentityRef::parse(" tg:123 "),
            Ok(IdentityRef::new(ChannelKind::Telegram, "123"))
        );
        assert_eq!(
            IdentityRef::parse("slack:U0123").map(|r| r.key()),
            Ok("slack:U0123".to_owned())
        );
        assert!(IdentityRef::parse("matrix:@a").is_err());
        assert!(IdentityRef::parse("signal:+4912345").is_err());
        assert!(IdentityRef::parse("telegram:").is_err());
        assert!(IdentityRef::parse("telegram 1").is_err());
        assert!(IdentityRef::parse("slack:a b").is_err());
    }

    #[test]
    fn link_into_merges_and_unlink_from_drops_singletons() {
        let r = |s: &str| IdentityRef::parse(s).unwrap_or_else(|e| panic!("{e}"));
        let mut groups = Vec::new();
        let a = Uuid::new_v4();
        assert!(link_into(&mut groups, &[r("tg:1")], a).is_err());
        link_into(&mut groups, &[r("tg:1"), r("slack:U2")], a).unwrap_or_else(|e| panic!("{e}"));
        link_into(&mut groups, &[r("dc:3"), r("dc:4")], Uuid::new_v4())
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(groups.len(), 2);
        link_into(&mut groups, &[r("slack:U2"), r("dc:3")], Uuid::new_v4())
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].identities.len(), 4);
        assert!(unlink_from(&mut groups, &r("dc:3")));
        assert!(!unlink_from(&mut groups, &r("dc:3")));
        assert!(unlink_from(&mut groups, &r("dc:4")));
        assert!(unlink_from(&mut groups, &r("slack:U2")));
        assert!(groups.is_empty());
    }
}
