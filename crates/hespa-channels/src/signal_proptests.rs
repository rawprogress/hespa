//! Property tests for the Signal bridge's pure parsers (`signal-cli` JSON-RPC lines,
//! `receive` envelopes, UTF-16 mention spans, ids and attachment names).

use std::collections::HashSet;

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
            prop::sample::select(vec!["\u{FFFC}", "a", " ", "😀", "é", "日本", "\n", "@x"]),
            0..16
        )
        .prop_map(|p| p.concat()),
    ]
}

fn mention() -> impl Strategy<Value = Value> {
    (
        prop_oneof![0u64..20, any::<u64>()],
        prop_oneof![0u64..4, any::<u64>()],
        proptest::option::of(prop::sample::select(vec!["+4915100000001", "+49 151 000-00002", "", "x"])),
        proptest::option::of(any::<String>()),
    )
        .prop_map(|(start, length, number, name)| {
            json!({"start": start, "length": length, "number": number, "name": name, "uuid": "u-1"})
        })
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn mention_spans_never_panic(text in text(), mentions in prop::collection::vec(mention(), 0..5)) {
        let out = apply_mentions(&text, &mentions, "+4915100000001");
        if mentions.is_empty() {
            prop_assert_eq!(out, String::from_utf16_lossy(&text.encode_utf16().collect::<Vec<_>>()));
        }
    }

    #[test]
    fn attachment_names_are_plain_file_names(name in proptest::option::of(prop_oneof![
        any::<String>(),
        "(\\.\\./|/|\\\\|\\.)*[a-zA-Z0-9 ;,.é😀]{0,20}",
    ])) {
        let safe = sanitize_filename(name.as_deref());
        prop_assert!(!safe.is_empty());
        prop_assert!(!safe.starts_with('.'));
        prop_assert!(!safe.contains(['/', '\\']));
        prop_assert!(safe.chars().count() <= 120);
        prop_assert!(safe != ".." && safe != ".");
    }

    #[test]
    fn id_and_rpc_helpers_never_panic(s in text(), data in proptest::option::of(prop_oneof![
        Just(json!({"retryAfterSeconds": 3})),
        Just(json!({"response": {"results": [{"type": "RATE_LIMIT_FAILURE", "retryAfterSeconds": 1e308}]}})),
        Just(json!([[[[[[[[[[1]]]]]]]]]])),
        Just(json!("retry after 5")),
    ])) {
        let _ = normalize_chat_id(&s);
        let _ = normalize_number(&s);
        let _ = looks_like_number(&s);
        let _ = is_uuid_like(&s);
        let _ = parse_message_ref(&s);
        let _ = target_params(&s);
        let _ = sanitize_mime(&s);
        let _ = classify_line(&s);
        if let Some(secs) = retry_after_hint(&s, data.as_ref()) {
            prop_assert!(secs.is_finite() && secs > 0.0);
        }
        let _ = fatal_stderr_hint(&s, "+4915100000001");
    }

    #[test]
    fn receive_envelopes_never_panic(
        source in prop_oneof![Just("+4915100000002".to_owned()), any::<String>()],
        ts in any::<i64>(),
        message in proptest::option::of(text()),
        mentions in prop::collection::vec(mention(), 0..3),
        group in proptest::option::of(prop_oneof![Just("group.abc=".to_owned()), any::<String>()]),
        quote in any::<bool>(),
        attachments in prop::collection::vec((any::<String>(), proptest::option::of(any::<String>()), any::<u64>()), 0..3),
        reaction in any::<bool>(),
    ) {
        let mut data = json!({"timestamp": ts, "message": message, "mentions": mentions});
        if let Some(group) = group {
            data["groupInfo"] = json!({"groupId": group, "type": "DELIVER"});
        }
        if quote {
            data["quote"] = json!({"id": ts, "author": source, "authorNumber": source, "text": "q"});
        }
        if reaction {
            data["reaction"] = json!({"emoji": "👍", "targetSentTimestamp": ts, "isRemove": false});
        }
        data["attachments"] = attachments
            .iter()
            .map(|(ct, name, size)| json!({"contentType": ct, "filename": name, "id": "a1", "size": size, "voiceNote": size % 2 == 0}))
            .collect();
        let params = json!({"account": "+4915100000001", "envelope": {
            "source": source, "sourceNumber": source, "sourceUuid": "a1b2c3d4-0000-4000-8000-000000000002",
            "sourceName": "Alice", "timestamp": ts, "dataMessage": data,
        }});
        let ctx = ParseCtx {
            account: "+4915100000001".to_owned(),
            uuid_chats: HashSet::new(),
            number_ids: ["+4915100000002".to_owned()].into_iter().collect(),
        };
        let _ = parse_receive(&params, &ctx);
        let line = json!({"jsonrpc": "2.0", "method": "receive", "params": params}).to_string();
        let _ = classify_line(&line);
        let _ = receive_params(serde_json::from_str(&line).unwrap_or(Value::Null));
    }
}
