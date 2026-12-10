//! Cross-channel continuity shared by the Telegram, Discord and Slack bridges (they run in
//! the daemon process).
//!
//! * Identity links (`hespa identity link telegram:1 slack:U2`): linked identities share
//!   the routed session per bot, so switching threads in one chat switches the others.
//! * Most recently active surface: a session's replies go only to the chat that sent it
//!   the latest message, so a person who moved from Telegram to Slack gets the answer in
//!   Slack and not in both.

use std::collections::HashMap;
use std::sync::Mutex;

use hespa_proto::{ChannelKind, IdentityGroup, IdentityRef};
use uuid::Uuid;

/// One chat on one platform.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Surface {
    pub channel: ChannelKind,
    pub chat: String,
}

impl Surface {
    pub(crate) fn new(channel: ChannelKind, chat: impl Into<String>) -> Self {
        Self {
            channel,
            chat: chat.into(),
        }
    }
}

#[derive(Debug, Default)]
struct State {
    /// `channel:id` -> link group.
    groups: HashMap<String, Uuid>,
    /// Active session per (link group, bot).
    active: HashMap<(Uuid, Uuid), Uuid>,
    /// Surface that sent the latest message to a session.
    last_surface: HashMap<Uuid, Surface>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    let mut guard = STATE.lock().ok()?;
    Some(f(guard.get_or_insert_with(State::default)))
}

/// Replaces the identity links (from `ServerFrame::IdentityLinks`).
pub(crate) fn set_groups(groups: &[IdentityGroup]) {
    with_state(|s| {
        s.groups = groups
            .iter()
            .flat_map(|g| g.identities.iter().map(move |i| (i.key(), g.id)))
            .collect();
        let live: std::collections::HashSet<Uuid> = groups.iter().map(|g| g.id).collect();
        s.active.retain(|(group, _), _| live.contains(group));
    });
}

fn group_of(state: &State, identities: &[IdentityRef]) -> Option<Uuid> {
    identities
        .iter()
        .find_map(|i| state.groups.get(&i.key()).copied())
}

/// The session linked identities last chose for `bot_id` (`None` when unlinked or unset).
pub(crate) fn linked_session(identities: &[IdentityRef], bot_id: Uuid) -> Option<Uuid> {
    with_state(|s| {
        let group = group_of(s, identities)?;
        s.active.get(&(group, bot_id)).copied()
    })
    .flatten()
}

/// Records the session chosen for `bot_id` for every identity linked to `identities`
/// (`None` returns them to the bot's main session).
pub(crate) fn set_linked_session(identities: &[IdentityRef], bot_id: Uuid, session: Option<Uuid>) {
    with_state(|s| {
        if let Some(group) = group_of(s, identities) {
            match session {
                Some(sid) => {
                    s.active.insert((group, bot_id), sid);
                }
                None => {
                    s.active.remove(&(group, bot_id));
                }
            }
        }
    });
}

/// Whether `identities` belong to a link group.
pub(crate) fn is_linked(identities: &[IdentityRef]) -> bool {
    with_state(|s| group_of(s, identities).is_some()).unwrap_or(false)
}

/// Records that `surface` just sent a message to `session_id`.
pub(crate) fn note_surface(session_id: Uuid, surface: Surface) {
    with_state(|s| {
        s.last_surface.insert(session_id, surface);
    });
}

/// Whether events of `session_id` should go to `surface`: yes unless another surface sent
/// the session its latest message.
pub(crate) fn should_deliver(session_id: Uuid, surface: &Surface) -> bool {
    with_state(|s| {
        s.last_surface
            .get(&session_id)
            .is_none_or(|last| last == surface)
    })
    .unwrap_or(true)
}

/// Identities for a chat message: the sender (when known) and the chat itself.
pub(crate) fn identities(channel: ChannelKind, sender: Option<&str>, chat: &str) -> Vec<IdentityRef> {
    let mut out = Vec::with_capacity(2);
    if let Some(user) = sender.map(str::trim).filter(|u| !u.is_empty()) {
        out.push(IdentityRef::new(channel, user));
    }
    if sender.is_none_or(|u| u.trim() != chat) {
        out.push(IdentityRef::new(channel, chat));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn linked_identities_share_sessions_and_latest_surface_wins() {
        let group = IdentityGroup {
            id: Uuid::new_v4(),
            identities: vec![
                IdentityRef::new(ChannelKind::Telegram, "1001"),
                IdentityRef::new(ChannelKind::Slack, "U2002"),
            ],
        };
        set_groups(std::slice::from_ref(&group));
        let tg = identities(ChannelKind::Telegram, Some("1001"), "1001");
        assert_eq!(tg, vec![IdentityRef::new(ChannelKind::Telegram, "1001")]);
        let slack = identities(ChannelKind::Slack, Some("U2002"), "D99");
        assert_eq!(slack.len(), 2);
        assert!(is_linked(&tg) && is_linked(&slack));
        assert!(!is_linked(&identities(ChannelKind::Discord, Some("7"), "8")));

        let bot = Uuid::new_v4();
        let thread = Uuid::new_v4();
        assert!(linked_session(&slack, bot).is_none());
        set_linked_session(&tg, bot, Some(thread));
        assert_eq!(linked_session(&slack, bot), Some(thread));
        set_linked_session(&slack, bot, None);
        assert!(linked_session(&tg, bot).is_none());

        let sid = Uuid::new_v4();
        let tg_surface = Surface::new(ChannelKind::Telegram, "1001");
        let slack_surface = Surface::new(ChannelKind::Slack, "D99");
        assert!(should_deliver(sid, &tg_surface) && should_deliver(sid, &slack_surface));
        note_surface(sid, tg_surface.clone());
        assert!(should_deliver(sid, &tg_surface));
        note_surface(sid, slack_surface.clone());
        assert!(!should_deliver(sid, &tg_surface));
        assert!(should_deliver(sid, &slack_surface));
    }
}
