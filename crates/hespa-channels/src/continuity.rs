//! Cross-channel continuity shared by the channel bridges (they run in the daemon process).
//!
//! * Identity links (`hespa identity link telegram:1 slack:U2`): linked identities share
//!   the routed session per bot, so switching threads in one chat switches the others
//!   (Telegram, Discord, Slack).
//! * Replies follow the turn: a turn's replies, prompts, deliverables and spoken replies
//!   go only to the chat whose message started it ([`ReplyOrigins`], from
//!   `TurnStarted.origin` / `UserMessage.origin`). A turn started from a local client
//!   (TUI, Web, CLI) stays local, a Telegram turn answers in Telegram even when a local
//!   message is queued behind it, and a person who moved from Telegram to Slack gets the
//!   answer in Slack and not in both. `[[routes]] mirror = true` opts a chat into every
//!   reply: each mirroring chat that wrote to a session (or got it by `/handoff`) receives
//!   its replies, whichever chat or app started the turn.
use std::collections::{HashMap, VecDeque};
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

/// Messages remembered per bridge until their turn starts.
const QUEUED_ORIGINS_CAP: usize = 256;
/// Chats remembered per session as mirror candidates.
const PAIRED_CHATS_CAP: usize = 16;

/// Where each session's current turn came from, as one bridge saw it.
///
/// A turn is bound to the origin of the message that starts it (`TurnStarted`): the turn's
/// replies stay with that chat even when newer messages are queued behind it, and a queued
/// message takes its own origin into its own turn. Each bridge reads this from its own
/// ordered event stream. Messages steered into a running turn join it and keep its origin;
/// turns of messages the daemon queued itself (goal continuations, loop ticks, hooks)
/// carry no origin and keep the previous turn's.
#[derive(Debug)]
pub(crate) struct ReplyOrigins {
    channel: ChannelKind,
    /// Origin of each session's current (or last) turn.
    turns: HashMap<Uuid, MessageOrigin>,
    /// Origins of queued messages by delivery id (oldest first), for `TurnStarted` events
    /// without an origin (the daemon restarted while the message was queued).
    queued: VecDeque<(Uuid, Option<MessageOrigin>)>,
    /// Chats of this bridge paired with each session (they wrote to it or got it by
    /// `/handoff`), oldest first: the candidates for mirrored replies.
    paired: HashMap<Uuid, Vec<String>>,
}

impl ReplyOrigins {
    pub(crate) fn new(channel: ChannelKind) -> Self {
        Self {
            channel,
            turns: HashMap::new(),
            queued: VecDeque::new(),
            paired: HashMap::new(),
        }
    }

    fn pair(&mut self, session_id: Uuid, chat: &str) {
        let chat = chat.trim();
        if chat.is_empty() {
            return;
        }
        let chats = self.paired.entry(session_id).or_default();
        chats.retain(|c| c != chat);
        chats.push(chat.to_owned());
        if chats.len() > PAIRED_CHATS_CAP {
            chats.remove(0);
        }
    }

    /// Chats paired with `session_id` that mirror every reply (`mirrors`), except
    /// `primary` (the chat that gets the reply anyway).
    pub(crate) fn mirror_chats(
        &self,
        session_id: Uuid,
        primary: Option<&str>,
        mirrors: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        self.paired
            .get(&session_id)
            .into_iter()
            .flatten()
            .filter(|c| primary.is_none_or(|p| p.trim() != c.as_str()) && mirrors(c))
            .cloned()
            .collect()
    }

    /// `/handoff` moved `session_id` to `chat`: its replies go there from now on.
    pub(crate) fn retarget(&mut self, session_id: Uuid, chat: &str) {
        self.turns.insert(
            session_id,
            MessageOrigin::channel(self.channel, chat.trim()),
        );
        self.pair(session_id, chat);
    }

    /// Follows the turns of `session_id` through its events.
    pub(crate) fn observe(&mut self, session_id: Uuid, payload: &EventPayload) {
        if let EventPayload::UserMessage {
            origin: Some(MessageOrigin::Channel { channel, chat }),
            ..
        } = payload
            && *channel == self.channel
        {
            self.pair(session_id, chat);
        }
        match payload {
            EventPayload::UserMessage {
                delivery_id,
                origin,
                steered: false,
                ..
            } => {
                if self.queued.len() >= QUEUED_ORIGINS_CAP {
                    self.queued.pop_front();
                }
                self.queued.push_back((*delivery_id, origin.clone()));
            }
            EventPayload::TurnStarted {
                delivery_id,
                origin,
            } => {
                let queued = self
                    .queued
                    .iter()
                    .position(|(id, _)| id == delivery_id)
                    .and_then(|i| self.queued.remove(i))
                    .and_then(|(_, origin)| origin);
                if let Some(origin) = origin.clone().or(queued) {
                    self.turns.insert(session_id, origin);
                }
            }
            _ => {}
        }
    }

    /// Whether replies of `session_id` go to `chat`: yes when its current turn came from
    /// `chat`, when the origin is unknown (e.g. after a restart, before any turn), or when
    /// the chat mirrors every reply.
    pub(crate) fn should_deliver(&self, session_id: Uuid, chat: &str, mirror: bool) -> bool {
        mirror
            || self
                .turns
                .get(&session_id)
                .is_none_or(|origin| origin.is_chat(self.channel, chat))
    }

    /// The chat of this bridge that started `session_id`'s current turn (`None` when the
    /// turn came from elsewhere or is unknown). Replies go there even when another chat
    /// wrote to the session since.
    pub(crate) fn turn_chat(&self, session_id: Uuid) -> Option<&str> {
        match self.turns.get(&session_id)? {
            MessageOrigin::Channel { channel, chat } if *channel == self.channel => {
                Some(chat.trim())
            }
            _ => None,
        }
    }

    /// The origin of `session_id`'s current turn (tests).
    #[cfg(test)]
    pub(crate) fn origin(&self, session_id: Uuid) -> Option<&MessageOrigin> {
        self.turns.get(&session_id)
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

    /// The chat of this bridge that started `session_id`'s current turn.
    pub(crate) fn turn_chat(&self, session_id: Uuid) -> Option<&str> {
        self.origins.turn_chat(session_id)
    }

    /// `/handoff` moved `session_id` to `chat`.
    pub(crate) fn retarget(&mut self, session_id: Uuid, chat: &str) {
        self.origins.retarget(session_id, chat);
    }

    /// Mirroring chats paired with `session_id`, except `primary` (see
    /// [`ReplyOrigins::mirror_chats`]).
    pub(crate) fn mirror_chats(
        &self,
        session_id: Uuid,
        primary: Option<&str>,
        mirrors: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        self.origins.mirror_chats(session_id, primary, mirrors)
    }

    /// Follows the turns of a session (`UserMessage` and `TurnStarted` events).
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

    fn user_message(id: Uuid, origin: Option<MessageOrigin>, steered: bool) -> EventPayload {
        EventPayload::UserMessage {
            delivery_id: id,
            text: "hi".to_owned(),
            attachments: Vec::new(),
            steered,
            origin,
        }
    }

    fn turn_started(id: Uuid, origin: Option<MessageOrigin>) -> EventPayload {
        EventPayload::TurnStarted {
            delivery_id: id,
            origin,
        }
    }

    /// A message that starts its turn right away (idle session).
    fn turn(tg: &mut ReplyOrigins, sid: Uuid, origin: Option<MessageOrigin>) {
        let id = Uuid::new_v4();
        tg.observe(sid, &user_message(id, origin.clone(), false));
        tg.observe(sid, &turn_started(id, origin));
    }

    #[test]
    fn mirror_chats_are_the_mirroring_chats_paired_with_the_session() {
        let mut tg = ReplyOrigins::new(ChannelKind::Telegram);
        let sid = Uuid::new_v4();
        let from = |chat: &str| Some(MessageOrigin::channel(ChannelKind::Telegram, chat));
        tg.observe(sid, &user_message(Uuid::new_v4(), from("1"), false));
        tg.observe(sid, &user_message(Uuid::new_v4(), from("2"), true));
        // Another bridge's chats and local messages pair nothing here.
        tg.observe(
            sid,
            &user_message(
                Uuid::new_v4(),
                Some(MessageOrigin::channel(ChannelKind::Slack, "C1")),
                false,
            ),
        );
        tg.observe(
            sid,
            &user_message(Uuid::new_v4(), Some(MessageOrigin::Local), false),
        );
        tg.retarget(sid, "3");
        let all = |_: &str| true;
        assert_eq!(tg.mirror_chats(sid, None, all), vec!["1", "2", "3"]);
        assert_eq!(tg.mirror_chats(sid, Some("2"), all), vec!["1", "3"]);
        assert_eq!(tg.mirror_chats(sid, None, |c| c != "1"), vec!["2", "3"]);
        assert!(tg.mirror_chats(Uuid::new_v4(), None, all).is_empty());
    }

    #[test]
    fn replies_follow_the_origin_of_the_turn() {
        let sid = Uuid::new_v4();
        let chat = MessageOrigin::channel(ChannelKind::Telegram, "1001");
        let mut tg = ReplyOrigins::new(ChannelKind::Telegram);
        // Unknown origin (e.g. after a restart): deliver as before.
        assert!(tg.should_deliver(sid, "1001", false));
        tg.retarget(sid, "1001");
        assert!(tg.should_deliver(sid, "1001", false));
        assert!(!tg.should_deliver(sid, "1002", false));

        // A local client continued the session: nothing goes to the chat unless mirrored.
        turn(&mut tg, sid, Some(MessageOrigin::Local));
        assert!(!tg.should_deliver(sid, "1001", false));
        assert!(tg.should_deliver(sid, "1001", true));

        // Daemon-queued turns (goal continuations, loop ticks) keep the previous origin.
        turn(&mut tg, sid, None);
        assert_eq!(tg.origin(sid), Some(&MessageOrigin::Local));

        // Job runs deliver to `deliver_to`, not to the chat.
        turn(&mut tg, sid, Some(MessageOrigin::Job));
        assert!(!tg.should_deliver(sid, "1001", false));

        // The chat writes again: replies come back.
        turn(&mut tg, sid, Some(chat.clone()));
        assert!(tg.should_deliver(sid, "1001", false));

        // A local message steered into the running chat turn keeps the turn's origin.
        tg.observe(
            sid,
            &user_message(Uuid::new_v4(), Some(MessageOrigin::Local), true),
        );
        assert_eq!(tg.origin(sid), Some(&chat));

        // Another channel started the next turn: its replies go there, not to Telegram.
        let slack = MessageOrigin::channel(ChannelKind::Slack, "D99");
        turn(&mut tg, sid, Some(slack.clone()));
        assert!(!tg.should_deliver(sid, "1001", false));
        let mut sl = ReplyOrigins::new(ChannelKind::Slack);
        turn(&mut sl, sid, Some(slack));
        assert!(sl.should_deliver(sid, "D99", false));
        // The same chat id on another platform is a different chat.
        turn(&mut sl, sid, Some(chat));
        assert!(!sl.should_deliver(sid, "1001", false));
    }

    #[test]
    fn a_queued_message_does_not_take_over_the_running_turn() {
        let sid = Uuid::new_v4();
        let chat = MessageOrigin::channel(ChannelKind::Telegram, "1001");
        let mut tg = ReplyOrigins::new(ChannelKind::Telegram);
        turn(&mut tg, sid, Some(chat.clone()));

        // A local message is queued behind the running Telegram turn.
        let local = Uuid::new_v4();
        tg.observe(sid, &user_message(local, Some(MessageOrigin::Local), false));
        assert_eq!(tg.origin(sid), Some(&chat));
        assert!(tg.should_deliver(sid, "1001", false));

        // Its own turn starts: local from now on.
        tg.observe(sid, &turn_started(local, Some(MessageOrigin::Local)));
        assert!(!tg.should_deliver(sid, "1001", false));

        // After a daemon restart the event has no origin: the queued message's is used.
        let again = Uuid::new_v4();
        tg.observe(sid, &user_message(again, Some(chat.clone()), false));
        assert!(!tg.should_deliver(sid, "1001", false));
        tg.observe(sid, &turn_started(again, None));
        assert_eq!(tg.origin(sid), Some(&chat));
    }
}
