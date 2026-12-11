//! Property tests for the channel bridges' pure text handling: message splitting per
//! platform limit, Telegram HTML rendering, command and button-payload parsers, mention
//! handling and the email header / MIME / reply parsers.
//!
//! Inbound chat text, button payloads and mail are attacker-controlled. Properties: no
//! function panics, chunks respect the platform limit and lose nothing, Telegram HTML is
//! balanced and fully escaped, and button payloads Hespa encodes decode to the same value.
//!
//! Raise the case counts locally with `PROPTEST_CASES=5000 cargo test -p hespa-channels --lib proptests`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use proptest::prelude::*;
use uuid::Uuid;

use crate::common::{
    contains_mention, parse_duration_token, parse_effort_arg, parse_export_format_arg,
    parse_goal_arg, parse_kanban_arg, parse_loop_arg, parse_model_arg, parse_permission_mode_arg,
    sanitize_filename, split_message, truncate_chars,
};
use crate::interactive::{
    PromptAction, compose_message, decode_prompt_action, encode_prompt_action, fit_head, fit_label,
};
use crate::tg_format::{escape_html, markdown_to_telegram_html};

fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config
}

/// Chat-like text: Markdown syntax, fences, mentions, newlines, wide and combining
/// characters, emoji and surrogate-pair code points.
fn chat_text() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        3 => "[a-zA-Z0-9 ]{1,12}",
        1 => prop::sample::select(vec![
            "\n", "\n\n", "```", "```rust\n", "~~~", "`", "**", "__", "*", "_", "~~", "[", "](",
            ")", "<", ">", "&", "\"", "> ", "# ", "- ", "| a | b |\n", "@hespa", "@bot@host",
            "/stop", "\u{FFFC}", "é", "😀", "👩‍💻", "\u{301}", "\t", "\r\n", "日本語",
        ]).prop_map(str::to_owned),
        1 => any::<String>(),
    ];
    prop::collection::vec(piece, 0..30).prop_map(|p| p.concat())
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Checks that `html` only contains the tags the Telegram renderer emits, balanced and
/// properly nested, and that every `&` starts an entity.
fn check_telegram_html(html: &str) -> Result<(), String> {
    const TAGS: &[&str] = &["b", "i", "s", "u", "code", "pre", "a", "blockquote"];
    let mut stack: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find(['<', '&', '>']) {
        let tail = &rest[pos..];
        if tail.starts_with('>') {
            return Err(format!(
                "raw `>` at …{}",
                tail.chars().take(20).collect::<String>()
            ));
        }
        if let Some(after) = tail.strip_prefix('&') {
            let ok = ["&amp;", "&lt;", "&gt;", "&quot;"]
                .iter()
                .any(|e| tail.starts_with(e));
            if !ok {
                return Err(format!(
                    "bare `&` at …{}",
                    tail.chars().take(20).collect::<String>()
                ));
            }
            rest = after;
            continue;
        }
        let end = tail
            .find('>')
            .ok_or_else(|| "unterminated tag".to_owned())?;
        let inner = &tail[1..end];
        if let Some(name) = inner.strip_prefix('/') {
            match stack.pop() {
                Some(open) if open == name => {}
                other => return Err(format!("`</{name}>` closes {other:?}")),
            }
        } else {
            let name = inner.split(' ').next().unwrap_or_default();
            if !TAGS.contains(&name) {
                return Err(format!("unknown tag `<{inner}>`"));
            }
            let attrs = &inner[name.len()..];
            if !attrs.is_empty() {
                // Only `href="…"` / `class="…"` with no raw quote inside.
                let ok = (attrs.starts_with(" href=\"") || attrs.starts_with(" class=\""))
                    && attrs.ends_with('"')
                    && attrs.matches('"').count() == 2;
                if !ok {
                    return Err(format!("bad attributes `<{inner}>`"));
                }
            }
            stack.push(name.to_owned());
        }
        rest = &tail[end + 1..];
    }
    if stack.is_empty() {
        Ok(())
    } else {
        Err(format!("unclosed {stack:?}"))
    }
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn split_message_respects_the_limit_and_loses_nothing(text in chat_text(), limit in 1usize..200) {
        let chunks = split_message(&text, limit);
        prop_assert_eq!(chunks.is_empty(), text.is_empty());
        for chunk in &chunks {
            prop_assert!(char_len(chunk) <= limit, "chunk of {} chars > {limit}: {chunk:?}", char_len(chunk));
            prop_assert!(!chunk.is_empty());
        }
        if !text.contains("```") && !text.contains("~~~") {
            prop_assert_eq!(chunks.concat(), text);
        }
    }

    #[test]
    fn platform_splitters_respect_their_limits(text in chat_text(), limit in 1usize..120) {
        for (name, chunks) in [
            ("telegram", crate::telegram::split_telegram_message(&text, limit)),
            ("slack", crate::slack::split_slack_message(&text, limit)),
            ("discord", crate::discord::split_discord_message(&text, limit)),
        ] {
            for chunk in &chunks {
                prop_assert!(char_len(chunk) <= limit, "{name}: {} chars > {limit}", char_len(chunk));
            }
        }
    }

    #[test]
    fn truncation_helpers_bound_their_output(text in chat_text(), max in 4usize..80) {
        let t = truncate_chars(&text, max);
        prop_assert!(char_len(&t) <= max + 3);
        prop_assert!(text.starts_with(t.trim_end_matches("...")));
        prop_assert!(char_len(&fit_label(&text, max)) <= max);
        let (head, truncated) = fit_head(&text, max);
        prop_assert!(char_len(&head) <= max, "fit_head {} > {max}", char_len(&head));
        prop_assert_eq!(truncated, char_len(&text) > max);
        let note = "Withdrawn.";
        let composed = compose_message(&text, Some(note), max + char_len(note) + 2);
        prop_assert!(char_len(&composed) <= max + char_len(note) + 2, "{composed:?}");
        prop_assert!(composed.ends_with(note));
    }

    #[test]
    fn telegram_html_is_balanced_and_escaped(md in chat_text()) {
        let html = markdown_to_telegram_html(&md);
        if let Err(problem) = check_telegram_html(&html) {
            prop_assert!(false, "{problem}\nmarkdown: {md:?}\nhtml: {html:?}");
        }
        prop_assert!(check_telegram_html(&escape_html(&md)).is_ok());
    }

    #[test]
    fn command_parsers_never_panic(text in prop_oneof![
        chat_text(),
        ("/[a-z]{1,8}(@[a-z_]{1,10})?", chat_text()).prop_map(|(c, a)| format!("{c} {a}")),
        "(<@U[A-Z0-9]{3,8}>|<@[^>]{0,5}>?| )*[^\n]{0,12}",
    ]) {
        let _ = crate::telegram::parse_command(&text);
        let _ = crate::slack::parse_command(&text);
        let _ = crate::discord::parse_command(&text);
        let stripped = crate::slack::strip_slack_mentions(&text);
        prop_assert!(text.contains(stripped.trim()));
        let _ = parse_goal_arg(&text);
        let _ = parse_loop_arg(&text);
        let _ = parse_kanban_arg(&text);
        let _ = parse_duration_token(&text);
        let _ = parse_model_arg(&text);
        let _ = parse_effort_arg(&text);
        let _ = parse_permission_mode_arg(&text);
        let _ = parse_export_format_arg(&text);
        let _ = contains_mention(&text, "@hespa");
        let _ = crate::common::hub_target(&text);
    }

    #[test]
    fn permission_payloads_round_trip(
        sid in any::<u128>().prop_map(Uuid::from_u128),
        request_id in "[^\\x00]{1,40}",
        action in 0u8..3,
    ) {
        use crate::discord::{DiscordPermAction, decode_perm_custom_id, encode_perm_custom_id};
        use crate::slack::{SlackPermAction, decode_perm_value, encode_perm_value};
        use crate::telegram::{PermAction, decode_perm_callback, encode_perm_callback};
        let tg = [PermAction::Once, PermAction::Always, PermAction::Deny][usize::from(action)];
        let decoded = decode_perm_callback(&encode_perm_callback(tg, sid, &request_id)).unwrap();
        prop_assert_eq!((decoded.action, decoded.session_id, decoded.request_id), (tg, sid, request_id.clone()));
        let dc = [DiscordPermAction::Once, DiscordPermAction::Always, DiscordPermAction::Deny][usize::from(action)];
        let decoded = decode_perm_custom_id(&encode_perm_custom_id(dc, sid, &request_id)).unwrap();
        prop_assert_eq!((decoded.action, decoded.session_id, decoded.request_id), (dc, sid, request_id.clone()));
        let sl = [SlackPermAction::Once, SlackPermAction::Always, SlackPermAction::Deny][usize::from(action)];
        let decoded = decode_perm_value(&encode_perm_value(sl, sid, &request_id)).unwrap();
        prop_assert_eq!((decoded.action, decoded.session_id, decoded.request_id), (sl, sid, request_id));
    }

    #[test]
    fn button_payload_decoders_never_panic(data in prop_oneof![
        any::<String>(),
        "(perm|hq|hp|x):[^:]{0,40}(:[^:]{0,40}){0,3}",
    ]) {
        let _ = crate::telegram::decode_perm_callback(&data);
        let _ = crate::discord::decode_perm_custom_id(&data);
        let _ = crate::slack::decode_perm_value(&data);
        if let Some((token, action)) = decode_prompt_action(&data) {
            let encoded = encode_prompt_action(token, action);
            prop_assert_eq!(decode_prompt_action(&encoded), Some((token, action)));
        }
    }

    #[test]
    fn prompt_actions_round_trip(
        token in "[a-zA-Z0-9]{1,32}",
        kind in 0u8..4,
        question in any::<usize>(),
        option in any::<usize>(),
    ) {
        let action = match kind {
            0 => PromptAction::Choose { question, option },
            1 => PromptAction::PlanApproveAuto,
            2 => PromptAction::PlanApproveManual,
            _ => PromptAction::PlanKeepPlanning,
        };
        let encoded = encode_prompt_action(&token, action);
        prop_assert_eq!(decode_prompt_action(&encoded), Some((token.as_str(), action)));
    }

    #[test]
    fn content_disposition_filenames_are_header_safe(name in any::<String>()) {
        let safe = sanitize_filename(&name);
        prop_assert!(!safe.is_empty());
        prop_assert!(!safe.contains(['"', '/', '\\']));
        prop_assert!(!safe.chars().any(char::is_control));
    }

    #[test]
    fn email_text_helpers_never_panic(text in chat_text(), header in prop_oneof![
        any::<String>(),
        "(Re|RE|Fwd|AW|WG|SV|Antw|Fw) ?: ?(\\[[a-z]{1,5}\\] )?[^\n]{0,20}",
        "[a-z.]{1,12}(;| )+(dkim|spf|dmarc|arc)=(pass|fail|none)( \\(.{0,8}\\))?( header\\.(d|i|from)=[a-z.@]{0,12})?(; ?)?",
    ]) {
        let (body, _) = crate::email::strip_quoted(&text);
        prop_assert!(char_len(&body) <= char_len(&text));
        let once = crate::email::strip_subject_prefixes(&header);
        let _ = crate::email::thread_title(&header);
        let _ = crate::email::parse_authentication_results(&header);
        let _ = crate::email::conversation_key(&header, &text);
        let _ = once;
    }

    #[test]
    fn mail_evaluation_never_panics(raw in mail(), allow_all in any::<bool>()) {
        let config = email_config(allow_all);
        let _ = crate::email::evaluate(raw.as_bytes(), &config);
    }

    #[test]
    fn arbitrary_mail_bytes_never_panic(raw in prop::collection::vec(any::<u8>(), 0..2048)) {
        let _ = crate::email::evaluate(&raw, &email_config(true));
    }
}

/// RFC 5322-ish messages with random headers, encodings and (multipart) MIME bodies.
fn mail() -> impl Strategy<Value = String> {
    let addr = prop_oneof![
        Just("alice@example.org".to_owned()),
        Just("hespa@example.org".to_owned()),
        Just("\"Ev il\" <evil@attacker.test>".to_owned()),
        Just("=?UTF-8?B?w6nDqQ==?= <alice@example.org>".to_owned()),
        "[a-z]{1,6}@[a-z]{1,6}\\.[a-z]{2,3}",
        any::<String>(),
    ];
    let header = prop_oneof![
        addr.clone().prop_map(|a| format!("From: {a}")),
        addr.prop_map(|a| format!("To: {a}")),
        "Subject: (Re: |=\\?UTF-8\\?Q\\?[a-z=0-9_]{0,10}\\?= )?[^\r\n]{0,20}".prop_map(|s| s),
        "Message-ID: <[a-z0-9.@]{0,16}>?",
        "In-Reply-To: <[a-z0-9.@]{0,16}>",
        "References: (<[a-z0-9.@]{1,10}> ?){0,4}",
        "Authentication-Results: [a-z.]{1,10}; (dkim|spf|dmarc)=(pass|fail) header\\.(d|from)=[a-z.]{1,12}",
        "Auto-Submitted: (auto-replied|no)",
        "Precedence: (bulk|list)",
        "List-Id: <[a-z.]{1,10}>",
        "X-Hespa-Loop: [a-z0-9]{0,8}",
        "Content-Transfer-Encoding: (base64|quoted-printable|7bit|x-junk)",
        "Content-Type: (text/plain|text/html|multipart/(mixed|alternative)); ?(charset=(utf-8|iso-8859-1|bogus)|boundary=\"?b1\"?)?",
    ];
    let body = prop_oneof![
        chat_text(),
        Just("--b1\r\nContent-Type: text/plain\r\n\r\nhello\r\n--b1\r\nContent-Type: application/pdf; name=\"../../x.pdf\"\r\nContent-Disposition: attachment; filename=\"../../x.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--b1--\r\n".to_owned()),
        "(=[0-9A-F]{2}|=\r\n|[a-z ]){0,40}",
        "[A-Za-z0-9+/=\r\n]{0,60}",
        Just("On Mon, Alice wrote:\n> quoted\n> more".to_owned()),
    ];
    (prop::collection::vec(header, 0..10), body)
        .prop_map(|(headers, body)| format!("{}\r\n\r\n{body}", headers.join("\r\n")))
}

fn email_config(allow_all: bool) -> hespa_proto::EmailConfig {
    serde_json::from_value(serde_json::json!({
        "imap_host": "127.0.0.1",
        "smtp_host": "127.0.0.1",
        "username": "hespa@example.org",
        "password_env": "UNUSED",
        "default_bot": "assistant",
        "allowed_senders": if allow_all { vec!["*", "@example.org"] } else { vec!["alice@example.org"] },
        "trusted_authserv_id": "mx.example.org",
        "require_authentication": !allow_all,
    }))
    .unwrap()
}
