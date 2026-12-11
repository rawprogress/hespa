//! Property tests for the Matrix bridge's pure parsers (`mxc://` URIs, reply fallbacks,
//! `m.room.message` events, Markdown to HTML).

use proptest::prelude::*;
use serde_json::{Value, json};

use super::*;

fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        prop::collection::vec(
            prop::sample::select(vec![
                "> ",
                ">",
                "<@alice:example.org> ",
                "\n",
                "\n\n",
                "a",
                "**b**",
                "`c`",
                "```",
                "<script>",
                "&",
                "😀",
                "é",
                "mxc://",
                "/",
                "@hespa:example.org",
            ]),
            0..16
        )
        .prop_map(|p| p.concat()),
    ]
}

fn json_leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        text().prop_map(Value::String),
        Just(json!({})),
        Just(json!([])),
    ]
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn mxc_uris_split_into_plain_parts(uri in prop_oneof![
        any::<String>(),
        "(mxc://)?[a-z.:0-9]{0,12}(/[A-Za-z0-9_./-]{0,12}){0,2}",
    ]) {
        if let Some((server, id)) = parse_mxc(&uri) {
            prop_assert!(!server.is_empty() && !id.is_empty());
            prop_assert!(!id.contains('/'));
            prop_assert!(!server.contains('/'));
        }
    }

    #[test]
    fn text_helpers_never_panic(body in text()) {
        let stripped = strip_reply_fallback(&body);
        prop_assert!(body.ends_with(stripped) || stripped.is_empty() || body.contains(stripped));
        let _ = markdown_to_html(&body);
        let _ = text_content(&body, Some("$event"));
        let _ = same_homeserver(&body, "@a:example.org");
    }

    #[test]
    fn room_events_never_panic(
        body in proptest::option::of(text()),
        formatted in proptest::option::of(text()),
        msgtype in proptest::option::of(prop::sample::select(vec![
            "m.text", "m.notice", "m.emote", "m.image", "m.file", "m.audio", "m.video", "x",
        ])),
        url in proptest::option::of(prop_oneof![Just("mxc://example.org/abc".to_owned()), text()]),
        relates in proptest::option::of(prop_oneof![
            Just(json!({"rel_type": "m.replace", "event_id": "$1"})),
            Just(json!({"m.in_reply_to": {"event_id": "$1"}})),
            Just(json!({"rel_type": "m.thread", "event_id": "$1", "m.in_reply_to": {"event_id": 7}})),
            json_leaf(),
        ]),
        extra in prop::collection::vec((prop::sample::select(vec!["info", "file", "sender", "event_id", "origin_server_ts", "m.mentions"]), json_leaf()), 0..3),
        is_dm in any::<bool>(),
    ) {
        let mut content = json!({"body": body, "msgtype": msgtype, "url": url, "formatted_body": formatted, "format": "org.matrix.custom.html"});
        if let Some(relates) = relates {
            content["m.relates_to"] = relates;
        }
        let mut ev = json!({"type": "m.room.message", "event_id": "$2", "sender": "@alice:example.org", "origin_server_ts": 1, "content": content});
        for (key, value) in extra {
            if key == "info" || key == "file" || key == "m.mentions" {
                ev["content"][key] = value;
            } else {
                ev[key] = value;
            }
        }
        let _ = inbound_from_event("!room:example.org", &ev, is_dm);
        let _ = event_mentions_user(&ev, "@hespa:example.org");
    }
}
