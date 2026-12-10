//! Job output delivery: decides where a finished run's output goes (`delivery` policy ×
//! `deliver_to` targets) and builds the LLM-free digest of Inbox items.

use chrono::{DateTime, Utc};
use hespa_proto::{ChannelKind, DeliveryTarget, JobDelivery, JobRunOutcome, PostfachItem};

/// All channel kinds, for broadcasting to "every bridge's Inbox targets".
const ALL_CHANNELS: [ChannelKind; 3] = [
    ChannelKind::Telegram,
    ChannelKind::Discord,
    ChannelKind::Slack,
];

/// Where one run's output goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliveryPlan {
    /// Record an Inbox item; the flag says whether it is pushed (channel bridges and
    /// desktop / ntfy / Web Push notifications) or recorded quietly.
    pub inbox: Option<bool>,
    /// Send to the configured ntfy topic.
    pub ntfy: bool,
    /// Channel deliveries (`None` chat = the bridge's Inbox targets).
    pub channels: Vec<(ChannelKind, Option<String>)>,
}

impl DeliveryPlan {
    pub fn is_empty(&self) -> bool {
        self.inbox.is_none() && !self.ntfy && self.channels.is_empty()
    }
}

/// Decides delivery for a run with `outcome` and output `text`.
///
/// - `silent` never delivers; `inbox_always` delivers every outcome; the other policies
///   deliver actionable runs only (`succeeded` / `failed`; `inbox_on_output` also needs text).
/// - `digest` records actionable output quietly in the Inbox for the next digest job.
/// - Without `deliver_to`, output goes to the Inbox (pushed as usual); `channel_push`
///   sends it to every bridge's Inbox targets and records it quietly.
/// - With `deliver_to`, output goes exactly to the listed targets. A listed Inbox is only
///   pushed when it is the sole target, so nothing is delivered twice.
pub fn plan_delivery(
    delivery: JobDelivery,
    deliver_to: &[DeliveryTarget],
    outcome: JobRunOutcome,
    text: &str,
) -> DeliveryPlan {
    let actionable = matches!(outcome, JobRunOutcome::Succeeded | JobRunOutcome::Failed);
    let fires = match delivery {
        JobDelivery::Silent => false,
        JobDelivery::InboxAlways => true,
        JobDelivery::InboxOnOutput => actionable && !text.trim().is_empty(),
        JobDelivery::ChannelPush | JobDelivery::Digest => actionable,
    };
    if !fires {
        return DeliveryPlan::default();
    }
    if delivery == JobDelivery::Digest {
        return DeliveryPlan {
            inbox: Some(false),
            ..DeliveryPlan::default()
        };
    }
    if deliver_to.is_empty() {
        return if delivery == JobDelivery::ChannelPush {
            DeliveryPlan {
                inbox: Some(false),
                ntfy: false,
                channels: ALL_CHANNELS.iter().map(|c| (*c, None)).collect(),
            }
        } else {
            DeliveryPlan {
                inbox: Some(true),
                ..DeliveryPlan::default()
            }
        };
    }
    let mut plan = DeliveryPlan::default();
    let mut inbox_listed = false;
    for target in deliver_to {
        match target {
            DeliveryTarget::Inbox => inbox_listed = true,
            DeliveryTarget::Ntfy => plan.ntfy = true,
            DeliveryTarget::Channel { channel, chat } => {
                let entry = (*channel, chat.as_deref().map(str::trim).map(str::to_owned));
                if !plan.channels.contains(&entry) {
                    plan.channels.push(entry);
                }
            }
        }
    }
    if inbox_listed {
        plan.inbox = Some(!plan.ntfy && plan.channels.is_empty());
    }
    plan
}

/// Maximum characters of one item's summary in a digest line.
const DIGEST_LINE_CHARS: usize = 160;

/// Builds the LLM-free digest text: one line per item, oldest first.
pub fn format_digest(items: &[(PostfachItem, Option<String>)], since: DateTime<Utc>) -> String {
    let mut lines = vec![format!(
        "{} Inbox item{} since {}:",
        items.len(),
        if items.len() == 1 { "" } else { "s" },
        since.format("%Y-%m-%d %H:%M UTC")
    )];
    for (item, bot_name) in items {
        let first_line = item
            .summary
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default();
        let snippet = truncate(first_line, DIGEST_LINE_CHARS);
        let bot = bot_name
            .as_deref()
            .map(|n| format!("@{n} "))
            .unwrap_or_default();
        if snippet.is_empty() {
            lines.push(format!("- {bot}{}", item.title));
        } else {
            lines.push(format!("- {bot}{}: {snippet}", item.title));
        }
    }
    lines.join("\n")
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use uuid::Uuid;

    fn tg(chat: &str) -> DeliveryTarget {
        DeliveryTarget::channel(ChannelKind::Telegram, chat)
    }

    #[test]
    fn policies_without_targets_keep_inbox_behavior() {
        let ok = JobRunOutcome::Succeeded;
        let quiet = JobRunOutcome::NothingToDo;
        assert!(plan_delivery(JobDelivery::Silent, &[], ok, "x").is_empty());
        assert_eq!(
            plan_delivery(JobDelivery::InboxOnOutput, &[], ok, "x").inbox,
            Some(true)
        );
        assert!(plan_delivery(JobDelivery::InboxOnOutput, &[], ok, "  ").is_empty());
        assert!(plan_delivery(JobDelivery::InboxOnOutput, &[], quiet, "x").is_empty());
        assert_eq!(
            plan_delivery(JobDelivery::InboxAlways, &[], quiet, "").inbox,
            Some(true)
        );
        let push = plan_delivery(JobDelivery::ChannelPush, &[], ok, "x");
        assert_eq!(push.inbox, Some(false));
        assert_eq!(push.channels.len(), 3);
        assert!(push.channels.iter().all(|(_, chat)| chat.is_none()));
        assert!(plan_delivery(JobDelivery::ChannelPush, &[], quiet, "x").is_empty());
    }

    #[test]
    fn explicit_targets_fan_out_without_duplicates() {
        let ok = JobRunOutcome::Succeeded;
        let plan = plan_delivery(
            JobDelivery::InboxOnOutput,
            &[tg("1"), DeliveryTarget::Ntfy, tg("1"), tg("2")],
            ok,
            "done",
        );
        assert_eq!(plan.inbox, None);
        assert!(plan.ntfy);
        assert_eq!(
            plan.channels,
            vec![
                (ChannelKind::Telegram, Some("1".to_owned())),
                (ChannelKind::Telegram, Some("2".to_owned()))
            ]
        );
        // Inbox alone is pushed; next to other targets it is recorded quietly.
        assert_eq!(
            plan_delivery(
                JobDelivery::InboxOnOutput,
                &[DeliveryTarget::Inbox],
                ok,
                "x"
            )
            .inbox,
            Some(true)
        );
        let both = plan_delivery(
            JobDelivery::ChannelPush,
            &[DeliveryTarget::Inbox, tg("9")],
            ok,
            "x",
        );
        assert_eq!(both.inbox, Some(false));
        assert_eq!(both.channels.len(), 1);
        // Failures are actionable too.
        assert!(
            !plan_delivery(
                JobDelivery::InboxOnOutput,
                &[tg("1")],
                JobRunOutcome::Failed,
                "boom"
            )
            .is_empty()
        );
    }

    #[test]
    fn digest_policy_records_quietly_and_ignores_targets() {
        let plan = plan_delivery(
            JobDelivery::Digest,
            &[tg("1")],
            JobRunOutcome::Succeeded,
            "x",
        );
        assert_eq!(plan.inbox, Some(false));
        assert!(plan.channels.is_empty());
        assert!(
            plan_delivery(JobDelivery::Digest, &[], JobRunOutcome::NothingToDo, "x").is_empty()
        );
    }

    #[test]
    fn digest_lists_one_line_per_item() {
        let since = Utc.with_ymd_and_hms(2026, 12, 10, 7, 0, 0).unwrap();
        let item = |title: &str, summary: &str| PostfachItem {
            id: Uuid::new_v4(),
            bot_id: Uuid::new_v4(),
            session_id: None,
            title: title.to_owned(),
            summary: summary.to_owned(),
            read: false,
            created_at: since,
            untrusted: false,
        };
        let long = "y".repeat(400);
        let text = format_digest(
            &[
                (
                    item("Routine: news", "\n  Three new posts\nmore"),
                    Some("research".to_owned()),
                ),
                (item("Build", ""), None),
                (item("Long", &long), None),
            ],
            since,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "3 Inbox items since 2026-12-10 07:00 UTC:");
        assert_eq!(lines[1], "- @research Routine: news: Three new posts");
        assert_eq!(lines[2], "- Build");
        assert!(lines[3].ends_with('…'));
        assert!(lines[3].chars().count() < 200);
    }
}
