//! Cross-channel continuity shared by the channel bridges (they run in the daemon process).
//!
//! * Identity links (`hespa identity link telegram:1 slack:U2`): linked identities share
//!   the routed session per bot, so switching threads in one chat switches the others
//!   (Telegram, Discord, Slack).
//! * Replies follow the message: a session's replies, prompts, deliverables and spoken
//!   replies go only to the chat that sent the session its latest message
//!   ([`ReplyOrigins`], from `UserMessage.origin`). A turn started from a local client
//!   (TUI, Web, CLI) stays local; a person who moved from Telegram to Slack gets the answer
//!   in Slack and not in both. `[[routes]] mirror = true` opts a chat into every reply.
use std::collections::HashMap;
use std::sync::Mutex;

use hespa_proto::{ChannelKind, EventPayload, IdentityGroup, IdentityRef, MessageOrigin};
use uuid::Uuid;

#[derive(Debug, Default)]
struct State {
    /// `channel:id` -> link group.
    groups: HashMap<String, Uuid>,
    /// Active session per (link group, bot).
    active: HashMap<(Uuid, Uuid), Uuid>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Serializes tests that replace the process-wide identity links.
#[cfg(test)]
pub(crate) static TEST_LINKS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
#[cfg(test)]
pub(crate) fn is_linked(identities: &[IdentityRef]) -> bool {
    with_state(|s| group_of(s, identities).is_some()).unwrap_or(false)
}

/// Where each session's latest message came from, as one bridge saw it.
///
/// Each bridge tracks this from its own ordered event stream (`UserMessage.origin`), so
/// the replies that follow a message are judged against that message, not against a
/// newer one another bridge already saw. Messages the daemon queued itself (goal
/// continuations, loop ticks, jobs) carry no origin and keep the previous one; a message
/// steered into a running turn keeps the turn's origin.
#[derive(Debug)]
pub(crate) struct ReplyOrigins {
    channel: ChannelKind,
    latest: HashMap<Uuid, MessageOrigin>,
}

impl ReplyOrigins {
    pub(crate) fn new(channel: ChannelKind) -> Self {
        Self {
            channel,
            latest: HashMap::new(),
        }
    }

    /// `chat` just sent a message to `session_id` (or a command moved the session there).
    pub(crate) fn note_sent(&mut self, session_id: Uuid, chat: &str) {
        self.latest.insert(
            session_id,
            MessageOrigin::channel(self.channel, chat.trim()),
        );
    }

    /// Records the origin of a `UserMessage` event of `session_id`.
    pub(crate) fn observe(&mut self, session_id: Uuid, payload: &EventPayload) {
        if let EventPayload::UserMessage {
            origin: Some(origin),
            steered: false,
            ..
        } = payload
        {
            self.latest.insert(session_id, origin.clone());
        }
    }

    /// Whether replies of `session_id` go to `chat`: yes when its latest message came from
    /// `chat`, when the origin is unknown (e.g. after a restart, before any message), or
    /// when the chat mirrors every reply.
    pub(crate) fn should_deliver(&self, session_id: Uuid, chat: &str, mirror: bool) -> bool {
        mirror
            || self
                .latest
                .get(&session_id)
                .is_none_or(|origin| origin.is_chat(self.channel, chat))
    }

    /// The recorded origin of `session_id` (tests).
    #[cfg(test)]
    pub(crate) fn origin(&self, session_id: Uuid) -> Option<&MessageOrigin> {
        self.latest.get(&session_id)
    }
}

/// One bridge's continuity view: which user a direct-message chat belongs to, so a
/// linked user id (`slack:U0123`) also matches their DM channel (`D0456`).
#[derive(Debug)]
pub(crate) struct ChatContinuity {
    channel: ChannelKind,
    dm_user: HashMap<String, String>,
    origins: ReplyOrigins,
}

impl ChatContinuity {
    pub(crate) fn new(channel: ChannelKind) -> Self {
        Self {
            channel,
            dm_user: HashMap::new(),
            origins: ReplyOrigins::new(channel),
        }
    }

    /// Records the user of a direct-message chat (group chats are matched by chat id only).
    pub(crate) fn note_dm_user(&mut self, chat: &str, user: &str) {
        let (chat, user) = (chat.trim(), user.trim());
        if !chat.is_empty() && !user.is_empty() {
            self.dm_user.insert(chat.to_owned(), user.to_owned());
        }
    }

    pub(crate) fn identities(&self, chat: &str) -> Vec<IdentityRef> {
        identities(
            self.channel,
            self.dm_user.get(chat).map(String::as_str),
            chat,
        )
    }

    /// The session linked identities chose for `bot_id`, else `local`.
    pub(crate) fn thread(&self, chat: &str, bot_id: Uuid, local: Option<Uuid>) -> Option<Uuid> {
        linked_session(&self.identities(chat), bot_id).or(local)
    }

    /// Shares a thread choice with linked identities (`main_id` stands in for "back to main").
    pub(crate) fn share_thread(
        &self,
        chat: &str,
        bot_id: Uuid,
        session: Option<Uuid>,
        main_id: Option<Uuid>,
    ) {
        set_linked_session(&self.identities(chat), bot_id, session.or(main_id));
    }

    /// Whether events of `session_id` should go to `chat` (see [`ReplyOrigins`]).
    pub(crate) fn should_deliver(&self, session_id: Uuid, chat: &str, mirror: bool) -> bool {
        self.origins.should_deliver(session_id, chat, mirror)
    }

    /// Records that `chat` just sent a message to `session_id`.
    pub(crate) fn note_sent(&mut self, session_id: Uuid, chat: &str) {
        self.origins.note_sent(session_id, chat);
    }

    /// Records the origin of a session event (only `UserMessage` events carry one).
    pub(crate) fn observe(&mut self, session_id: Uuid, payload: &EventPayload) {
        self.origins.observe(session_id, payload);
    }
}

/// Identities for a chat message: the sender (when known) and the chat itself.
pub(crate) fn identities(
    channel: ChannelKind,
    sender: Option<&str>,
    chat: &str,
) -> Vec<IdentityRef> {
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
    fn dm_users_match_linked_user_ids() {
        let _guard = TEST_LINKS_LOCK.blocking_lock();
        let group = IdentityGroup {
            id: Uuid::new_v4(),
            identities: vec![
                IdentityRef::new(ChannelKind::Telegram, "3003"),
                IdentityRef::new(ChannelKind::Discord, "U4004"),
            ],
        };
        set_groups(std::slice::from_ref(&group));
        let mut dc = ChatContinuity::new(ChannelKind::Discord);
        assert!(!is_linked(&dc.identities("D1")));
        dc.note_dm_user("D1", "U4004");
        assert!(is_linked(&dc.identities("D1")));
        let tg = ChatContinuity::new(ChannelKind::Telegram);
        let bot = Uuid::new_v4();
        let main = Uuid::new_v4();
        let thread = Uuid::new_v4();
        tg.share_thread("3003", bot, Some(thread), Some(main));
        assert_eq!(dc.thread("D1", bot, None), Some(thread));
        dc.share_thread("D1", bot, None, Some(main));
        assert_eq!(tg.thread("3003", bot, Some(thread)), Some(main));
        // Unlinked chats keep their own selection.
        assert_eq!(dc.thread("C9", bot, Some(thread)), Some(thread));
    }

    #[test]
    fn linked_identities_share_sessions() {
        let _guard = TEST_LINKS_LOCK.blocking_lock();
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
        assert!(!is_linked(&identities(
            ChannelKind::Discord,
            Some("7"),
            "8"
        )));

        let bot = Uuid::new_v4();
        let thread = Uuid::new_v4();
        assert!(linked_session(&slack, bot).is_none());
        set_linked_session(&tg, bot, Some(thread));
        assert_eq!(linked_session(&slack, bot), Some(thread));
        set_linked_session(&slack, bot, None);
        assert!(linked_session(&tg, bot).is_none());
    }

    fn user_message(origin: Option<MessageOrigin>, steered: bool) -> EventPayload {
        EventPayload::UserMessage {
            delivery_id: Uuid::new_v4(),
            text: "hi".to_owned(),
            attachments: Vec::new(),
            steered,
            origin,
        }
    }

    #[test]
    fn replies_follow_the_origin_of_the_latest_message() {
        let sid = Uuid::new_v4();
        let mut tg = ReplyOrigins::new(ChannelKind::Telegram);
        // Unknown origin (e.g. after a restart): deliver as before.
        assert!(tg.should_deliver(sid, "1001", false));
        tg.note_sent(sid, "1001");
        assert!(tg.should_deliver(sid, "1001", false));
        assert!(!tg.should_deliver(sid, "1002", false));

        // A local client continued the session: nothing goes to the chat unless mirrored.
        tg.observe(sid, &user_message(Some(MessageOrigin::Local), false));
        assert!(!tg.should_deliver(sid, "1001", false));
        assert!(tg.should_deliver(sid, "1001", true));

        // Daemon-queued turns (goal continuations, loop ticks) keep the previous origin.
        tg.observe(sid, &user_message(None, false));
        assert_eq!(tg.origin(sid), Some(&MessageOrigin::Local));

        // Job runs deliver to `deliver_to`, not to the chat.
        tg.observe(sid, &user_message(Some(MessageOrigin::Job), false));
        assert!(!tg.should_deliver(sid, "1001", false));

        // The chat writes again: replies come back.
        let chat = MessageOrigin::channel(ChannelKind::Telegram, "1001");
        tg.observe(sid, &user_message(Some(chat.clone()), false));
        assert!(tg.should_deliver(sid, "1001", false));

        // A local message steered into the running chat turn keeps the turn's origin.
        tg.observe(sid, &user_message(Some(MessageOrigin::Local), true));
        assert_eq!(tg.origin(sid), Some(&chat));

        // Another channel wrote last: its replies go there, not to Telegram.
        let slack = MessageOrigin::channel(ChannelKind::Slack, "D99");
        tg.observe(sid, &user_message(Some(slack.clone()), false));
        assert!(!tg.should_deliver(sid, "1001", false));
        let mut sl = ReplyOrigins::new(ChannelKind::Slack);
        sl.observe(sid, &user_message(Some(slack), false));
        assert!(sl.should_deliver(sid, "D99", false));
        // The same chat id on another platform is a different chat.
        sl.observe(sid, &user_message(Some(chat), false));
        assert!(!sl.should_deliver(sid, "1001", false));
    }
}
