//! `/needs` in chat bridges: the local "What needs me?" queue with one-tap buttons for
//! the actions that need no extra input (Allow, Always, Deny, Approve, Reject, Resume, Ack)
//! and `/needs <action> <id>` text commands for everything else.
//!
//! Pure, platform-neutral parsing, rendering and button payloads shared by the Telegram,
//! Discord and Slack bridges. Buttons carry `ny:<token>:<code>` where the token is a short
//! hash of the item id, so payloads fit every platform limit (Telegram 64 bytes); the bridge
//! maps tokens back to item ids with [`NeedsTokens`].

use std::collections::{HashMap, VecDeque};

use hespa_proto::cockpit::{find_needs_you_item, needs_you_short_ids};
use hespa_proto::{
    NeedsYouAction, NeedsYouActionKind, NeedsYouItem, NeedsYouSnapshot, NeedsYouUrgency,
    compact_age,
};

use crate::common::truncate_chars;
use crate::interactive::{ButtonStyle, PromptButton, fit_label};

/// Items listed by `/needs` (the rest is summarized as a count).
pub(crate) const NEEDS_LIST_LIMIT: usize = 10;

/// Title characters shown per listed item.
const NEEDS_TITLE_MAX_CHARS: usize = 80;

/// Maximum item tokens remembered per bridge (oldest evicted first).
const MAX_NEEDS_TOKENS: usize = 512;

pub(crate) const NEEDS_USAGE: &str = "Usage: /needs · /needs <allow|always|deny|approve|reject|resume|ack> <id> [reason] · /needs reply <id> <message>";

/// A parsed `/needs` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParsedNeedsCmd {
    List,
    Act {
        query: String,
        action: NeedsYouAction,
    },
}

/// Parses `/needs [list] | <verb> <id> [reason|message]`.
pub(crate) fn parse_needs_arg(raw: &str) -> Result<ParsedNeedsCmd, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("list") {
        return Ok(ParsedNeedsCmd::List);
    }
    let mut parts = trimmed.splitn(3, char::is_whitespace);
    let verb = parts.next().unwrap_or_default().to_ascii_lowercase();
    let query = parts.next().map(str::trim).unwrap_or_default();
    let rest = parts.next().map(str::trim).unwrap_or_default();
    if query.is_empty() {
        return Err(NEEDS_USAGE);
    }
    let reason = (!rest.is_empty()).then(|| rest.to_owned());
    let action = match verb.as_str() {
        "allow" => NeedsYouAction::Allow,
        "always" => NeedsYouAction::AllowAlways,
        "deny" => NeedsYouAction::Deny { reason },
        "approve" => NeedsYouAction::Approve { auto_accept: false },
        "reject" => NeedsYouAction::Reject { reason },
        "resume" => NeedsYouAction::Resume,
        "ack" | "read" => NeedsYouAction::Ack,
        "reply" => {
            if rest.is_empty() {
                return Err(NEEDS_USAGE);
            }
            NeedsYouAction::Reply {
                message: rest.to_owned(),
            }
        }
        _ => return Err(NEEDS_USAGE),
    };
    Ok(ParsedNeedsCmd::Act {
        query: query.to_owned(),
        action,
    })
}

/// Chat verb of an action (`/needs <verb> <id>`).
const fn action_verb(kind: NeedsYouActionKind) -> &'static str {
    match kind {
        NeedsYouActionKind::Allow => "allow",
        NeedsYouActionKind::AllowAlways => "always",
        NeedsYouActionKind::Deny => "deny",
        NeedsYouActionKind::Answer => "answer",
        NeedsYouActionKind::Approve => "approve",
        NeedsYouActionKind::Reject => "reject",
        NeedsYouActionKind::Resume => "resume",
        NeedsYouActionKind::Reply => "reply",
        NeedsYouActionKind::Ack => "ack",
    }
}

/// One-tap button code of an action that needs no extra input.
const fn button_code(kind: NeedsYouActionKind) -> Option<char> {
    match kind {
        NeedsYouActionKind::Allow => Some('a'),
        NeedsYouActionKind::AllowAlways => Some('w'),
        NeedsYouActionKind::Deny => Some('d'),
        NeedsYouActionKind::Approve => Some('p'),
        NeedsYouActionKind::Reject => Some('r'),
        NeedsYouActionKind::Resume => Some('s'),
        NeedsYouActionKind::Ack => Some('k'),
        NeedsYouActionKind::Answer | NeedsYouActionKind::Reply => None,
    }
}

const fn button_label(kind: NeedsYouActionKind) -> &'static str {
    match kind {
        NeedsYouActionKind::AllowAlways => "Always",
        other => other.label(),
    }
}

/// Stable short token of an item id (FNV-1a, 12 hex chars).
pub(crate) fn needs_token(item_id: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in item_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:012x}", hash & 0xffff_ffff_ffff)
}

/// Encodes a one-tap button payload (`ny:<token>:<code>`).
pub(crate) fn encode_needs_button(token: &str, kind: NeedsYouActionKind) -> Option<String> {
    button_code(kind).map(|code| format!("ny:{token}:{code}"))
}

/// Decodes a payload produced by [`encode_needs_button`] into `(token, action)`.
pub(crate) fn decode_needs_button(data: &str) -> Option<(&str, NeedsYouAction)> {
    let rest = data.strip_prefix("ny:")?;
    let (token, code) = rest.split_once(':')?;
    if token.is_empty() || token.len() > 32 || !token.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let action = match code {
        "a" => NeedsYouAction::Allow,
        "w" => NeedsYouAction::AllowAlways,
        "d" => NeedsYouAction::Deny { reason: None },
        "p" => NeedsYouAction::Approve { auto_accept: false },
        "r" => NeedsYouAction::Reject { reason: None },
        "s" => NeedsYouAction::Resume,
        "k" => NeedsYouAction::Ack,
        _ => return None,
    };
    Some((token, action))
}

/// Bridge-side map of button tokens (and listed items) back to item ids.
#[derive(Debug, Default)]
pub(crate) struct NeedsTokens {
    ids: HashMap<String, String>,
    order: VecDeque<String>,
    /// Items of the most recent listing (resolves `/needs <verb> <prefix>`).
    last_items: Vec<NeedsYouItem>,
}

impl NeedsTokens {
    /// Remembers the listed items (and their button tokens).
    pub(crate) fn remember(&mut self, items: &[NeedsYouItem]) {
        for item in items {
            let token = needs_token(&item.id);
            if self.ids.insert(token.clone(), item.id.clone()).is_none() {
                self.order.push_back(token);
            }
        }
        while self.order.len() > MAX_NEEDS_TOKENS {
            if let Some(old) = self.order.pop_front() {
                self.ids.remove(&old);
            }
        }
        self.last_items = items.to_vec();
    }

    /// Item id behind a button token.
    pub(crate) fn item_id(&self, token: &str) -> Option<&str> {
        self.ids.get(token).map(String::as_str)
    }

    /// Resolves a typed id or prefix against the last listing; falls back to the query
    /// itself (the daemon reports unknown ids).
    pub(crate) fn resolve(&self, query: &str) -> Result<String, String> {
        let query = query.trim();
        match find_needs_you_item(&self.last_items, query, None) {
            Ok(item) => Ok(item.id.clone()),
            // Several listed items share the prefix: ask for more characters.
            Err(err) if err.starts_with('`') => Err(err),
            Err(_) => Ok(query.to_owned()),
        }
    }
}

const fn urgency_marker(urgency: NeedsYouUrgency) -> &'static str {
    match urgency {
        NeedsYouUrgency::High => "!",
        NeedsYouUrgency::Normal => "•",
        NeedsYouUrgency::Low => "·",
    }
}

/// Renders the local queue for chat: the first [`NEEDS_LIST_LIMIT`] items, numbered (the
/// numbers match the button labels), with a count of the rest. `markdown` wraps ids and
/// commands in backticks (Discord, Slack).
pub(crate) fn format_needs_list(snapshot: &NeedsYouSnapshot, markdown: bool) -> String {
    format_needs_list_with(snapshot, markdown, true)
}

/// [`format_needs_list`] for platforms with (`buttons`) or without one-tap buttons.
pub(crate) fn format_needs_list_with(
    snapshot: &NeedsYouSnapshot,
    markdown: bool,
    buttons: bool,
) -> String {
    if snapshot.items.is_empty() {
        return "Nothing needs you right now.".to_owned();
    }
    let code = |s: &str| {
        if markdown {
            format!("`{s}`")
        } else {
            s.to_owned()
        }
    };
    let total = snapshot.items.len();
    let urgent = snapshot.urgent_count();
    let mut lines = vec![if urgent > 0 {
        format!("Needs you: {total} ({urgent} blocking an agent)")
    } else {
        format!("Needs you: {total}")
    }];
    let short = needs_you_short_ids(&snapshot.items);
    for (n, (item, handle)) in snapshot
        .items
        .iter()
        .zip(&short)
        .take(NEEDS_LIST_LIMIT)
        .enumerate()
    {
        lines.push(String::new());
        lines.push(format!(
            "{}. {} {} · {} · {}",
            n + 1,
            urgency_marker(item.urgency),
            item.kind.label(),
            item.origin_label(),
            compact_age(snapshot.generated_at, item.created_at)
        ));
        lines.push(format!(
            "   {}",
            truncate_chars(item.title.trim(), NEEDS_TITLE_MAX_CHARS)
        ));
        let verbs: Vec<&str> = item.actions.iter().map(|a| action_verb(*a)).collect();
        let verbs = if verbs.is_empty() {
            String::new()
        } else {
            format!(" · {}", verbs.join(", "))
        };
        lines.push(format!("   {}{verbs}", code(handle)));
    }
    let hidden = total.saturating_sub(NEEDS_LIST_LIMIT) + snapshot.truncated;
    if hidden > 0 {
        lines.push(String::new());
        lines.push(format!(
            "+{hidden} more (see {} or the Hespa app)",
            code("hespa needs")
        ));
    }
    lines.push(String::new());
    lines.push(format!(
        "{} {} / {}.",
        if buttons {
            "Tap a button, or reply"
        } else {
            "Reply"
        },
        code("/needs <action> <id> [reason]"),
        code("/needs reply <id> <message>")
    ));
    lines.join("\n")
}

/// One-tap buttons of the listed items: one group per item that has any, labels prefixed
/// with the item number of [`format_needs_list`].
pub(crate) fn needs_buttons(
    snapshot: &NeedsYouSnapshot,
    max_label_chars: usize,
) -> Vec<Vec<PromptButton>> {
    snapshot
        .items
        .iter()
        .take(NEEDS_LIST_LIMIT)
        .enumerate()
        .filter_map(|(n, item)| {
            let token = needs_token(&item.id);
            let group: Vec<PromptButton> = item
                .actions
                .iter()
                .filter_map(|kind| {
                    let data = encode_needs_button(&token, *kind)?;
                    Some(PromptButton {
                        label: fit_label(
                            &format!("{} {}", n + 1, button_label(*kind)),
                            max_label_chars,
                        ),
                        data,
                        style: if matches!(
                            kind,
                            NeedsYouActionKind::Allow | NeedsYouActionKind::Approve
                        ) {
                            ButtonStyle::Primary
                        } else {
                            ButtonStyle::Secondary
                        },
                    })
                })
                .collect();
            (!group.is_empty()).then_some(group)
        })
        .collect()
}

/// Reply line for a `needs_you_acted` frame.
pub(crate) fn format_needs_acted(item_id: &str, detail: &str) -> String {
    let detail = detail.trim();
    if detail.is_empty() {
        format!("{item_id}: done.")
    } else {
        format!("{item_id}: {detail}")
    }
}

#[cfg(test)]
pub(crate) fn sample_needs_snapshot() -> NeedsYouSnapshot {
    use chrono::{Duration, TimeZone, Utc};
    use hespa_proto::NeedsYouKind;
    let now = Utc
        .with_ymd_and_hms(2026, 12, 9, 12, 0, 0)
        .single()
        .unwrap_or_default();
    let item =
        |id: &str, kind: NeedsYouKind, title: &str, age: i64, actions: &[NeedsYouActionKind]| {
            NeedsYouItem {
                id: id.to_owned(),
                kind,
                urgency: kind.urgency(),
                host: None,
                bot_id: None,
                bot_name: "coder".to_owned(),
                session_id: None,
                session_title: None,
                title: title.to_owned(),
                detail: String::new(),
                created_at: now - Duration::seconds(age),
                actions: actions.to_vec(),
                permission: None,
                task_id: None,
                url: None,
            }
        };
    use NeedsYouActionKind as A;
    NeedsYouSnapshot {
        items: vec![
            item(
                "perm:11111111-1111-4111-8111-111111111111:req-1",
                NeedsYouKind::Permission,
                "Bash: cargo test",
                125,
                &[A::Allow, A::AllowAlways, A::Deny],
            ),
            item(
                "kanban:22222222-2222-4222-8222-222222222222",
                NeedsYouKind::KanbanBlocked,
                "Fix the login flow",
                3_700,
                &[A::Reply, A::Ack],
            ),
            item(
                "inbox:33333333-3333-4333-8333-333333333333",
                NeedsYouKind::InboxItem,
                "Daily digest",
                90_000,
                &[A::Ack],
            ),
        ],
        hosts: Vec::new(),
        truncated: 0,
        generated_at: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_list_and_actions() {
        assert_eq!(parse_needs_arg(""), Ok(ParsedNeedsCmd::List));
        assert_eq!(parse_needs_arg(" LIST "), Ok(ParsedNeedsCmd::List));
        assert_eq!(
            parse_needs_arg("allow perm:1a2b"),
            Ok(ParsedNeedsCmd::Act {
                query: "perm:1a2b".to_owned(),
                action: NeedsYouAction::Allow
            })
        );
        assert_eq!(
            parse_needs_arg("Deny perm:1a2b not now"),
            Ok(ParsedNeedsCmd::Act {
                query: "perm:1a2b".to_owned(),
                action: NeedsYouAction::Deny {
                    reason: Some("not now".to_owned())
                }
            })
        );
        assert_eq!(
            parse_needs_arg("reply kanban:9f8e ship it"),
            Ok(ParsedNeedsCmd::Act {
                query: "kanban:9f8e".to_owned(),
                action: NeedsYouAction::Reply {
                    message: "ship it".to_owned()
                }
            })
        );
        assert_eq!(parse_needs_arg("reply kanban:9f8e"), Err(NEEDS_USAGE));
        assert_eq!(parse_needs_arg("allow"), Err(NEEDS_USAGE));
        assert_eq!(parse_needs_arg("explode x"), Err(NEEDS_USAGE));
    }

    #[test]
    fn button_payloads_round_trip_and_fit_telegram() {
        let token = needs_token("perm:11111111-1111-4111-8111-111111111111:a-very-long-request-id");
        assert_eq!(token.len(), 12);
        for kind in [
            NeedsYouActionKind::Allow,
            NeedsYouActionKind::AllowAlways,
            NeedsYouActionKind::Deny,
            NeedsYouActionKind::Approve,
            NeedsYouActionKind::Reject,
            NeedsYouActionKind::Resume,
            NeedsYouActionKind::Ack,
        ] {
            let data = encode_needs_button(&token, kind).unwrap_or_default();
            assert!(data.len() <= 64);
            let decoded = decode_needs_button(&data).map(|(t, a)| (t.to_owned(), a.kind()));
            assert_eq!(decoded, Some((token.clone(), kind)));
        }
        assert_eq!(encode_needs_button(&token, NeedsYouActionKind::Reply), None);
        assert_eq!(decode_needs_button("ny:zz:a"), None);
        assert_eq!(decode_needs_button("ny:abc:x"), None);
        assert_eq!(decode_needs_button("hp:abc:a"), None);
    }

    #[test]
    fn list_numbers_items_and_buttons_match() {
        let snapshot = sample_needs_snapshot();
        let text = format_needs_list(&snapshot, true);
        assert!(text.starts_with("Needs you: 3 (1 blocking an agent)"));
        assert!(text.contains("1. ! Permission · coder · 2m"));
        assert!(text.contains("`perm:11111111` · allow, always, deny"));
        assert!(text.contains("2. • Blocked · coder · 1h01m"));
        assert!(text.contains("`kanban:22222222` · reply, ack"));
        assert!(text.contains("3. · Inbox · coder · 1d"));
        assert!(!text.contains("more"));
        let plain = format_needs_list(&snapshot, false);
        assert!(plain.contains("   perm:11111111 · allow"));
        assert!(!plain.contains('`'));

        let groups = needs_buttons(&snapshot, 40);
        let labels: Vec<Vec<&str>> = groups
            .iter()
            .map(|g| g.iter().map(|b| b.label.as_str()).collect())
            .collect();
        assert_eq!(
            labels,
            vec![
                vec!["1 Allow", "1 Always", "1 Deny"],
                vec!["2 Ack"],
                vec!["3 Ack"]
            ]
        );
        assert_eq!(
            decode_needs_button(&groups[0][0].data).map(|(t, _)| t.to_owned()),
            Some(needs_token(&snapshot.items[0].id))
        );
    }

    #[test]
    fn list_caps_items_and_counts_the_rest() {
        let mut snapshot = sample_needs_snapshot();
        let template = snapshot.items[2].clone();
        for i in 0..12 {
            let mut extra = template.clone();
            extra.id = format!("inbox:{i:08}-0000-4000-8000-000000000000");
            snapshot.items.push(extra);
        }
        snapshot.truncated = 2;
        let text = format_needs_list(&snapshot, false);
        assert!(text.contains("10. "));
        assert!(!text.contains("11. "));
        assert!(text.contains("+7 more"));
        assert_eq!(needs_buttons(&snapshot, 40).len(), 10);
        let empty = NeedsYouSnapshot::default();
        assert_eq!(
            format_needs_list(&empty, true),
            "Nothing needs you right now."
        );
    }

    #[test]
    fn tokens_resolve_buttons_and_prefixes() {
        let snapshot = sample_needs_snapshot();
        let mut tokens = NeedsTokens::default();
        tokens.remember(&snapshot.items);
        let id = &snapshot.items[1].id;
        assert_eq!(tokens.item_id(&needs_token(id)), Some(id.as_str()));
        assert_eq!(tokens.resolve("kanban:2222").as_ref(), Ok(id));
        assert_eq!(tokens.resolve("22222222").as_ref(), Ok(id));
        // Unknown ids go to the daemon as typed.
        assert_eq!(tokens.resolve("goal:abc"), Ok("goal:abc".to_owned()));
        // Ambiguous prefixes are reported.
        let mut twin = snapshot.items[2].clone();
        twin.id = "inbox:33333333-ffff-4333-8333-333333333333".to_owned();
        tokens.remember(&[snapshot.items[2].clone(), twin]);
        assert!(tokens.resolve("inbox:3333").is_err());
    }
}
