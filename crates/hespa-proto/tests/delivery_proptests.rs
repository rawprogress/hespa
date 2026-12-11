//! Property tests for `deliver_to` targets and `[[routes]]` entries: parsing never
//! panics, and what Hespa renders or writes parses back to the same value.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hespa_proto::{ChannelKind, ChannelRoute, DeliveryTarget};
use proptest::prelude::*;
use serde::{Deserialize, Serialize};

fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config
}

fn channel() -> impl Strategy<Value = ChannelKind> {
    prop::sample::select(vec![
        ChannelKind::Telegram,
        ChannelKind::Discord,
        ChannelKind::Slack,
        ChannelKind::Matrix,
        ChannelKind::Signal,
        ChannelKind::Email,
    ])
}

/// Realistic chat ids: Telegram (negative) numbers, Slack/Discord ids, Matrix room ids
/// and aliases (with `:`), Signal numbers and groups, email addresses; plus arbitrary
/// text without separators.
fn chat() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i64>().prop_map(|n| n.to_string()),
        "[CDG][A-Z0-9]{8,10}",
        "[!#][a-zA-Z0-9]{4,12}:[a-z]{2,8}\\.[a-z]{2,3}",
        "\\+[1-9][0-9]{6,13}",
        "group\\.[A-Za-z0-9+/=]{8,20}",
        "[a-z0-9.]{1,10}@[a-z]{2,8}\\.[a-z]{2,3}",
        "[^,\\s]{1,16}",
    ]
}

fn target() -> impl Strategy<Value = DeliveryTarget> {
    prop_oneof![
        Just(DeliveryTarget::Inbox),
        Just(DeliveryTarget::Ntfy),
        channel().prop_map(|channel| DeliveryTarget::Channel {
            channel,
            chat: None
        }),
        (channel(), chat()).prop_map(|(c, chat)| DeliveryTarget::channel(c, chat)),
    ]
}

fn opt_text() -> impl Strategy<Value = Option<String>> {
    proptest::option::of(any::<String>())
}

fn route() -> impl Strategy<Value = ChannelRoute> {
    (
        channel(),
        prop_oneof![chat(), any::<String>()],
        opt_text(),
        opt_text(),
        opt_text(),
        any::<bool>(),
        any::<bool>(),
        proptest::option::of(any::<bool>()),
    )
        .prop_map(
            |(channel, chat, user, bot, session, inbox, mirror, require_mention)| ChannelRoute {
                channel,
                chat,
                user,
                bot,
                session,
                inbox,
                mirror,
                require_mention,
            },
        )
}

fn normalized(mut route: ChannelRoute) -> ChannelRoute {
    route.chat = route.chat.trim().to_owned();
    route.user = route
        .user
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty());
    route
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Routes {
    #[serde(default)]
    routes: Vec<ChannelRoute>,
    #[serde(default)]
    deliver_to: Vec<DeliveryTarget>,
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn target_parsing_never_panics(raw in prop_oneof![
        any::<String>(),
        "(inbox|ntfy|telegram|tg|discord|slack|matrix|mx|signal|email|mail|INBOX|x)?(:[^,]{0,8})?([, ]+[a-z:0-9]{0,8}){0,3}",
    ]) {
        if let Ok(target) = raw.parse::<DeliveryTarget>() {
            // A parsed target always renders to something that parses back to it.
            prop_assert_eq!(target.to_string().parse::<DeliveryTarget>(), Ok(target));
        }
        if let Ok(list) = DeliveryTarget::parse_list(&raw) {
            prop_assert_eq!(DeliveryTarget::parse_list(&DeliveryTarget::join(&list)), Ok(list));
        }
    }

    #[test]
    fn target_round_trips(t in target()) {
        prop_assert_eq!(t.to_string().parse::<DeliveryTarget>(), Ok(t.clone()));
        let json = serde_json::to_string(&t).unwrap();
        prop_assert_eq!(serde_json::from_str::<DeliveryTarget>(&json).unwrap(), t);
    }

    #[test]
    fn target_list_round_trips(list in prop::collection::vec(target(), 0..6)) {
        let mut unique: Vec<DeliveryTarget> = Vec::new();
        for t in &list {
            if !unique.contains(t) {
                unique.push(t.clone());
            }
        }
        prop_assert_eq!(DeliveryTarget::parse_list(&DeliveryTarget::join(&list)), Ok(unique));
    }

    #[test]
    fn routes_round_trip_through_toml(
        routes in prop::collection::vec(route(), 0..4),
        deliver_to in prop::collection::vec(target(), 0..4),
    ) {
        let doc = Routes { routes, deliver_to };
        let text = toml::to_string(&doc).unwrap();
        let back: Routes = toml::from_str(&text).unwrap();
        // Reading trims `chat`/`user` and treats an empty `user` as "no user filter".
        let expected = Routes {
            routes: doc.routes.iter().cloned().map(normalized).collect(),
            deliver_to: doc.deliver_to.clone(),
        };
        prop_assert_eq!(&back, &expected);
        // Writing what was read changes nothing (stable config files).
        let again: Routes = toml::from_str(&toml::to_string(&back).unwrap()).unwrap();
        prop_assert_eq!(again, back);
    }

    #[test]
    fn integer_chat_ids_are_accepted(id in any::<i64>(), user in any::<i64>(), ch in channel()) {
        let text = format!("[[routes]]\nchannel = \"{}\"\nchat = {id}\nuser = {user}\n", ch.as_str());
        let back: Routes = toml::from_str(&text).unwrap();
        prop_assert_eq!(&back.routes[0].chat, &id.to_string());
        prop_assert_eq!(back.routes[0].user.clone(), Some(user.to_string()));
    }

    #[test]
    fn route_tables_never_panic(raw in prop_oneof![
        any::<String>(),
        prop::collection::vec(
            "(channel|chat|user|bot|session|inbox|mirror|require_mention|x) = (\"[^\"\\\\\n]{0,8}\"|-?[0-9]{1,20}|true|false|1\\.5|\\[\\]|\\{\\})",
            0..8,
        ).prop_map(|lines| format!("[[routes]]\n{}\n", lines.join("\n"))),
    ]) {
        let _ = toml::from_str::<Routes>(&raw);
    }
}
