//! Inbound chat text and button payloads of the Telegram, Slack and Discord bridges:
//! command parsing, mention stripping, permission-button decoding and message splitting.
#![no_main]

use hespa_channels::{discord, slack, telegram};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&limit, rest)) = data.split_first() else {
        return;
    };
    let text = String::from_utf8_lossy(rest);
    let _ = telegram::parse_command(&text);
    let _ = slack::parse_command(&text);
    let _ = discord::parse_command(&text);
    let _ = slack::strip_slack_mentions(&text);
    let _ = telegram::decode_perm_callback(&text);
    let _ = slack::decode_perm_value(&text);
    let _ = discord::decode_perm_custom_id(&text);
    let limit = usize::from(limit).max(1);
    for chunks in [
        telegram::split_telegram_message(&text, limit),
        slack::split_slack_message(&text, limit),
        discord::split_discord_message(&text, limit),
    ] {
        for chunk in chunks {
            assert!(chunk.chars().count() <= limit, "chunk over the platform limit");
        }
    }
});
