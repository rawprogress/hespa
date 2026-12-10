//! Escalation of unanswered high-urgency Needs-You items
//! (`[notifications.escalation]`).
//!
//! Every minute the local Needs-You queue is checked: a high-urgency item (permission
//! prompt, question, plan review, …) that is still waiting `after_mins` after its last
//! alert is re-sent, up to `max_retries` times; the last reminder goes out as `urgent`.
//! An item that disappears from the queue (answered or acknowledged from any client)
//! stops escalating. Reminders that quiet hours would hold are postponed, not counted.
//! The tracker is persisted with the notifier state (`notify_state.json`), so a daemon
//! restart neither repeats nor forgets reminders.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use chrono::{DateTime, Utc};
use hespa_proto::{
    EscalationConfig, NeedsYouItem, NeedsYouKind, NeedsYouUrgency, NotifyKind, NotifyPriority,
};
use tracing::{debug, warn};

use super::SessionManager;
use crate::notify::{Escalation, Notification};
use crate::remote::quiet;

/// How often the queue is checked.
const TICK: std::time::Duration = std::time::Duration::from_secs(60);

/// One reminder to send.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reminder {
    pub item: NeedsYouItem,
    pub attempt: u32,
    pub priority: NotifyPriority,
}

/// Updates `tracked` for the current queue and returns the reminders that are due.
/// `would_hold(priority)` tells whether quiet hours would hold a reminder now.
pub(crate) fn plan_reminders(
    tracked: &mut HashMap<String, Escalation>,
    items: &[NeedsYouItem],
    cfg: &EscalationConfig,
    now: DateTime<Utc>,
    would_hold: impl Fn(NotifyKind, NotifyPriority) -> bool,
) -> Vec<Reminder> {
    let live: Vec<&NeedsYouItem> = items
        .iter()
        .filter(|i| i.host.is_none() && i.urgency == NeedsYouUrgency::High)
        .collect();
    // Answered / acknowledged items stop escalating.
    tracked.retain(|id, _| live.iter().any(|i| &i.id == id));
    if !cfg.enabled || cfg.max_retries == 0 {
        return Vec::new();
    }
    let after = chrono::Duration::minutes(i64::from(cfg.after_mins.max(1)));
    let mut due = Vec::new();
    for item in live {
        let entry = tracked.entry(item.id.clone()).or_insert(Escalation {
            // The original alert went out when the item appeared.
            last_sent: item.created_at.min(now),
            retries: 0,
        });
        if entry.retries >= cfg.max_retries || now - entry.last_sent < after {
            continue;
        }
        let attempt = entry.retries + 1;
        let priority = if attempt >= cfg.max_retries {
            NotifyPriority::Urgent
        } else {
            NotifyPriority::High
        };
        if would_hold(notify_kind(item.kind), priority) {
            continue;
        }
        entry.retries = attempt;
        entry.last_sent = now;
        due.push(Reminder {
            item: item.clone(),
            attempt,
            priority,
        });
    }
    due
}

const fn notify_kind(kind: NeedsYouKind) -> NotifyKind {
    match kind {
        NeedsYouKind::Permission => NotifyKind::Permission,
        NeedsYouKind::Question => NotifyKind::Question,
        NeedsYouKind::PlanReview => NotifyKind::Plan,
        NeedsYouKind::InboxItem | NeedsYouKind::Proposal | NeedsYouKind::KanbanReview => {
            NotifyKind::Inbox
        }
        _ => NotifyKind::Failure,
    }
}

/// The notification for one reminder (permission prompts keep Allow / Deny).
pub(crate) fn reminder_notification(r: &Reminder, max: u32) -> Notification {
    let item = &r.item;
    let title = format!(
        "Reminder {}/{max}: {} ({})",
        r.attempt,
        item.kind.label(),
        item.origin_label()
    );
    let body = if item.detail.trim().is_empty() {
        item.title.clone()
    } else {
        format!("{} — {}", item.title, item.detail)
    };
    let mut n = Notification::new(notify_kind(item.kind), title, body).with_priority(r.priority);
    match (item.session_id, item.permission.as_ref()) {
        (Some(sid), Some(perm)) if item.kind == NeedsYouKind::Permission => {
            n = n.prompt(sid, &perm.request_id);
        }
        (Some(sid), _) => n = n.session(sid),
        _ => {}
    }
    n
}

impl SessionManager {
    /// One escalation pass (called every minute).
    pub(crate) async fn escalate_needs_you(&self, now: DateTime<Utc>) {
        let cfg = self.notifier.config().await;
        let snapshot = match self.local_needs_you().await {
            Ok(s) => s,
            Err(err) => {
                warn!(error = %err, "escalation: failed computing the Needs-You queue");
                return;
            }
        };
        let reminders = self.notifier.update_escalations(|tracked| {
            plan_reminders(tracked, &snapshot.items, &cfg.escalation, now, |kind, p| {
                quiet::delivery_with_priority(&cfg, kind, Some(p), now).hold
            })
        });
        for r in reminders {
            debug!(item = %r.item.id, attempt = r.attempt, "escalating unanswered Needs-You item");
            self.notifier
                .send(reminder_notification(&r, cfg.escalation.max_retries));
        }
    }
}

/// Spawns the minute ticker.
pub(super) fn spawn_escalation(weak: Weak<SessionManager>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(TICK);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let Some(mgr): Option<Arc<SessionManager>> = weak.upgrade() else {
                break;
            };
            mgr.escalate_needs_you(Utc::now()).await;
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use hespa_proto::NeedsYouActionKind;

    fn item(id: &str, urgency: NeedsYouUrgency, created: DateTime<Utc>) -> NeedsYouItem {
        NeedsYouItem {
            id: id.to_owned(),
            kind: NeedsYouKind::Question,
            urgency,
            host: None,
            bot_id: None,
            bot_name: "coder".to_owned(),
            session_id: None,
            session_title: None,
            title: "Which database?".to_owned(),
            detail: String::new(),
            created_at: created,
            actions: vec![NeedsYouActionKind::Answer],
            permission: None,
            task_id: None,
            url: None,
        }
    }

    #[test]
    fn reminders_follow_interval_cap_and_clear_on_ack() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 10, 9, 0, 0).unwrap();
        let cfg = EscalationConfig {
            enabled: true,
            after_mins: 10,
            max_retries: 2,
        };
        let items = vec![
            item("q1", NeedsYouUrgency::High, t0),
            item("low", NeedsYouUrgency::Low, t0),
        ];
        let mut tracked = HashMap::new();
        let never = |_: NotifyKind, _: NotifyPriority| false;
        let at = |m: i64| t0 + chrono::Duration::minutes(m);

        assert!(plan_reminders(&mut tracked, &items, &cfg, at(5), never).is_empty());
        let first = plan_reminders(&mut tracked, &items, &cfg, at(10), never);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].item.id, "q1");
        assert_eq!(
            (first[0].attempt, first[0].priority),
            (1, NotifyPriority::High)
        );
        assert!(plan_reminders(&mut tracked, &items, &cfg, at(15), never).is_empty());
        let second = plan_reminders(&mut tracked, &items, &cfg, at(20), never);
        assert_eq!(
            (second[0].attempt, second[0].priority),
            (2, NotifyPriority::Urgent)
        );
        // Max retries reached.
        assert!(plan_reminders(&mut tracked, &items, &cfg, at(60), never).is_empty());
        assert_eq!(tracked.len(), 1);

        // Acknowledged elsewhere: the item leaves the queue and the tracker.
        assert!(plan_reminders(&mut tracked, &items[1..], &cfg, at(61), never).is_empty());
        assert!(tracked.is_empty());

        let n = reminder_notification(&second[0], 2);
        assert_eq!(n.title, "Reminder 2/2: Question (coder)");
        assert_eq!(n.priority, Some(NotifyPriority::Urgent));
        assert_eq!(n.kind, NotifyKind::Question);
    }

    #[test]
    fn held_reminders_are_postponed_not_counted_and_disabled_does_nothing() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 10, 23, 0, 0).unwrap();
        let cfg = EscalationConfig {
            enabled: true,
            after_mins: 5,
            max_retries: 3,
        };
        let items = vec![item("q1", NeedsYouUrgency::High, t0)];
        let mut tracked = HashMap::new();
        let quiet = |_: NotifyKind, p: NotifyPriority| p != NotifyPriority::Urgent;
        let later = t0 + chrono::Duration::minutes(30);
        assert!(plan_reminders(&mut tracked, &items, &cfg, later, quiet).is_empty());
        assert_eq!(tracked["q1"].retries, 0);
        let awake = plan_reminders(&mut tracked, &items, &cfg, later, |_, _| false);
        assert_eq!(awake[0].attempt, 1);

        let off = EscalationConfig {
            enabled: false,
            ..cfg
        };
        let mut tracked = HashMap::new();
        assert!(plan_reminders(&mut tracked, &items, &off, later, |_, _| false).is_empty());
    }
}
