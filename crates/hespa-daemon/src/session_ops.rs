//! Power-User Session Operations: `/btw` snapshot prompt formatting, `/save`
//! transcript export (Markdown / JSON / standalone HTML) with secret redaction,
//! and `/handoff` delivery to configured Telegram, Discord or Slack channels.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use hespa_proto::{
    Bot, DiscordConfig, EventPayload, ExportFormat, HandoffTarget, HespaConfig, Session,
    SessionEvent, SlackConfig, TelegramConfig,
};
use serde_json::json;

const MAX_HANDOFF_CHARS: usize = 3500;

/// Redacts common API keys, bearer tokens, and Telegram/Discord bot tokens.
/// Returns `(redacted_text, replacement_count)`.
pub fn redact_secrets(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        // 1. "Bearer <token>"
        if input[i..].starts_with("Bearer ") {
            let after_prefix = i + 7;
            let end = scan_token_end(input, after_prefix);
            if end.saturating_sub(after_prefix) >= 8 {
                out.push_str("Bearer [REDACTED]");
                count += 1;
                i = end;
                continue;
            }
        }

        // 2. Known high-entropy prefixes (checked longest-first).
        if let Some(end) = match_prefixed_secret(input, i) {
            out.push_str("[REDACTED]");
            count += 1;
            i = end;
            continue;
        }

        // 3. Telegram bot token: 8-12 digits + ':' + 30+ base64url chars.
        if bytes[i].is_ascii_digit()
            && is_token_boundary(input, i)
            && let Some(end) = match_telegram_token(input, i)
        {
            out.push_str("[REDACTED]");
            count += 1;
            i = end;
            continue;
        }

        // 4. Discord bot token: 3 dot-separated base64url segments (20+.6+.20+).
        if is_base64url_byte(bytes[i])
            && is_token_boundary(input, i)
            && let Some(end) = match_discord_token(input, i)
        {
            out.push_str("[REDACTED]");
            count += 1;
            i = end;
            continue;
        }

        // Advance one UTF-8 character safely.
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, count)
}

fn is_token_boundary(input: &str, idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = input.as_bytes()[idx - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-')
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

fn is_base64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn scan_token_end(input: &str, start: usize) -> usize {
    let bytes = input.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_token_char(bytes[end]) {
        end += 1;
    }
    end
}

fn match_prefixed_secret(input: &str, idx: usize) -> Option<usize> {
    if !is_token_boundary(input, idx) {
        return None;
    }
    let slice = &input[idx..];
    let prefixes: &[(&str, usize)] = &[
        ("sk-ant-", 12),
        ("github_pat_", 20),
        ("ghp_", 20),
        ("xoxb-", 16),
        ("AIza", 20),
        ("AKIA", 16),
        ("sk-", 16),
    ];
    for &(prefix, min_suffix) in prefixes {
        if slice.starts_with(prefix) {
            let suffix_start = idx + prefix.len();
            let bytes = input.as_bytes();
            let mut end = suffix_start;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
            {
                end += 1;
            }
            if end.saturating_sub(suffix_start) >= min_suffix {
                return Some(end);
            }
        }
    }
    None
}

fn match_telegram_token(input: &str, idx: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut pos = idx;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    let digit_len = pos - idx;
    if !(8..=12).contains(&digit_len) || pos >= bytes.len() || bytes[pos] != b':' {
        return None;
    }
    pos += 1;
    let body_start = pos;
    while pos < bytes.len() && is_base64url_byte(bytes[pos]) {
        pos += 1;
    }
    if pos.saturating_sub(body_start) >= 30 {
        Some(pos)
    } else {
        None
    }
}

fn match_discord_token(input: &str, idx: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut pos = idx;
    while pos < bytes.len() && is_base64url_byte(bytes[pos]) {
        pos += 1;
    }
    let seg1 = pos - idx;
    if seg1 < 20 || pos >= bytes.len() || bytes[pos] != b'.' {
        return None;
    }
    pos += 1;
    let seg2_start = pos;
    while pos < bytes.len() && is_base64url_byte(bytes[pos]) {
        pos += 1;
    }
    let seg2 = pos - seg2_start;
    if seg2 < 6 || pos >= bytes.len() || bytes[pos] != b'.' {
        return None;
    }
    pos += 1;
    let seg3_start = pos;
    while pos < bytes.len() && is_base64url_byte(bytes[pos]) {
        pos += 1;
    }
    let seg3 = pos - seg3_start;
    if seg3 >= 20 { Some(pos) } else { None }
}

/// Renders a session's transcript in Markdown, JSON, or standalone dark-neutral HTML.
/// Returns `(filename, content, redacted_count)`.
pub fn export_session_transcript(
    bot: &Bot,
    session: &Session,
    events: &[SessionEvent],
    format: ExportFormat,
    should_redact: bool,
) -> (String, String, usize) {
    let slug = slugify(&format!("{}-{}", bot.name, session.title));
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let filename = format!("{slug}-{stamp}.{}", format.extension());

    let raw = match format {
        ExportFormat::Markdown => render_markdown(bot, session, events),
        ExportFormat::Json => render_json(bot, session, events),
        ExportFormat::Html => render_html(bot, session, events),
    };

    if should_redact {
        let (clean, count) = redact_secrets(&raw);
        (filename, clean, count)
    } else {
        (filename, raw, 0)
    }
}

/// Formats a read-only prompt for `/btw` side-questions from a snapshot of recent events.
pub fn build_btw_prompt(
    bot_name: &str,
    session_title: &str,
    recent_events: &[SessionEvent],
    question: &str,
) -> String {
    let transcript = format_compact_transcript(recent_events, 20, 6000);
    format!(
        "You are answering an isolated, read-only side question (`/btw`) about bot `{bot_name}` \
         session `{session_title}`. Do NOT modify any files or run destructive commands.\n\n\
         [Recent Session Snapshot]\n{transcript}\n\n\
         [Side Question]\n{question}\n\n\
         Answer concisely and directly."
    )
}

/// Formats a concise transcript recap suitable for a Telegram, Discord or Slack `/handoff`.
pub fn build_handoff_recap(bot: &Bot, session: &Session, events: &[SessionEvent]) -> String {
    let header = format!(
        "Hespa Handoff — {} / {} ({} events)\n\n",
        bot.name,
        session.title,
        events.len()
    );
    let body =
        format_compact_transcript(events, 12, MAX_HANDOFF_CHARS.saturating_sub(header.len()));
    let (safe_body, _) = redact_secrets(&body);
    format!("{header}{safe_body}")
}

/// Most recent entries and characters of the conversation a "fork from here" thread
/// hands to its fresh engine conversation.
const FORK_CONTEXT_ENTRIES: usize = 80;
const FORK_CONTEXT_CHARS: usize = 24_000;

/// The conversation up to `at_seq` of `parent`, prepended to the first message of a
/// thread forked there (the fork starts a fresh engine conversation).
pub fn build_fork_context(
    bot: &Bot,
    parent: &Session,
    events: &[SessionEvent],
    at_seq: i64,
) -> String {
    let transcript = format_compact_transcript(events, FORK_CONTEXT_ENTRIES, FORK_CONTEXT_CHARS);
    format!(
        "[Context: this thread was forked from `{}` (bot `{}`) at message #{at_seq}. \
         Conversation up to that point, oldest first; later messages of the original \
         thread are not part of this one]\n\n{transcript}\n\n[End of earlier conversation]",
        parent.title, bot.name
    )
}

/// Prepends the fork context to the first message of a forked thread.
pub fn with_fork_context(context: &str, text: &str) -> String {
    format!("{context}\n\n{text}")
}

/// Re-reads the daemon's `config.toml`. A missing file means defaults; an unreadable or
/// invalid one is an error (with `file:line`) instead of silently falling back.
pub fn load_hespa_config(path: &std::path::Path) -> Result<HespaConfig, String> {
    crate::config_validate::check_config_file(path)
        .map(|checked| checked.value)
        .map_err(|issue| issue.display_line())
}

/// Delivers a `/handoff` recap via the Telegram, Discord or Slack HTTP API.
/// Returns the detail message and the chat id the session was handed to.
pub async fn deliver_handoff(
    client: &reqwest::Client,
    target: HandoffTarget,
    chat_id_override: Option<&str>,
    recap: &str,
    telegram: Option<&TelegramConfig>,
    discord: Option<&DiscordConfig>,
    slack: Option<&SlackConfig>,
) -> Result<(String, String), String> {
    deliver_handoff_with_bases(
        client,
        target,
        chat_id_override,
        recap,
        (telegram, discord, slack),
        (
            "https://api.telegram.org",
            "https://discord.com/api/v10",
            "https://slack.com/api",
        ),
    )
    .await
}

/// Posts a `/handoff` recap to a Slack channel (`chat.postMessage`).
async fn deliver_slack_handoff(
    client: &reqwest::Client,
    chat_id_override: Option<&str>,
    recap: &str,
    slack: Option<&SlackConfig>,
    slack_base: &str,
) -> Result<(String, String), String> {
    let cfg = slack.ok_or_else(|| {
        "Slack is not configured in ~/.config/hespa/config.toml ([slack])".to_owned()
    })?;
    let token = std::env::var(&cfg.bot_token_env)
        .map_err(|_| format!("Slack bot token env var `{}` is not set", cfg.bot_token_env))?;
    let token = token.trim();
    if token.is_empty() {
        return Err(format!(
            "Slack bot token env var `{}` is empty",
            cfg.bot_token_env
        ));
    }
    let channel_id = chat_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| cfg.allowed_channel_ids.first().cloned())
        .ok_or_else(|| {
            "No Slack channel_id supplied and slack.allowed_channel_ids is empty".to_owned()
        })?;
    let url = format!("{}/chat.postMessage", slack_base.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .bearer_auth(token)
        .json(&json!({
            "channel": channel_id,
            "text": truncate_chars(recap, 3900),
        }))
        .send()
        .await
        .map_err(|err| format!("Slack HTTP request failed: {err}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Slack API returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    // Slack reports errors with HTTP 200 and `ok: false`.
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|err| format!("Slack API returned an unreadable body: {err}"))?;
    if body.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
        Ok((
            format!(
                "Handed off recap to Slack channel `{channel_id}`; the channel now continues this session."
            ),
            channel_id,
        ))
    } else {
        let error = body
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown error");
        Err(format!("Slack API error: {error}"))
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn deliver_handoff_with_bases(
    client: &reqwest::Client,
    target: HandoffTarget,
    chat_id_override: Option<&str>,
    recap: &str,
    (telegram, discord, slack): (
        Option<&TelegramConfig>,
        Option<&DiscordConfig>,
        Option<&SlackConfig>,
    ),
    (telegram_base, discord_base, slack_base): (&str, &str, &str),
) -> Result<(String, String), String> {
    match target {
        HandoffTarget::Slack => {
            deliver_slack_handoff(client, chat_id_override, recap, slack, slack_base).await
        }
        HandoffTarget::Telegram => {
            let cfg = telegram.ok_or_else(|| {
                "Telegram is not configured in ~/.config/hespa/config.toml ([telegram])".to_owned()
            })?;
            let token = std::env::var(&cfg.bot_token_env).map_err(|_| {
                format!(
                    "Telegram bot token env var `{}` is not set",
                    cfg.bot_token_env
                )
            })?;
            let token = token.trim();
            if token.is_empty() {
                return Err(format!(
                    "Telegram bot token env var `{}` is empty",
                    cfg.bot_token_env
                ));
            }
            let chat_id = chat_id_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| cfg.allowed_chat_ids.first().map(i64::to_string))
                .ok_or_else(|| {
                    "No Telegram chat_id supplied and telegram.allowed_chat_ids is empty".to_owned()
                })?;

            let url = format!(
                "{}/bot{}/sendMessage",
                telegram_base.trim_end_matches('/'),
                token
            );
            let resp = client
                .post(&url)
                .json(&json!({
                    "chat_id": chat_id,
                    "text": truncate_chars(recap, 3900),
                }))
                .send()
                .await
                .map_err(|err| format!("Telegram HTTP request failed: {err}"))?;
            if resp.status().is_success() {
                Ok((
                    format!(
                        "Handed off recap to Telegram chat `{chat_id}`; the chat now continues this session."
                    ),
                    chat_id,
                ))
            } else {
                Err(format!(
                    "Telegram API returned HTTP {}",
                    resp.status().as_u16()
                ))
            }
        }
        HandoffTarget::Discord => {
            let cfg = discord.ok_or_else(|| {
                "Discord is not configured in ~/.config/hespa/config.toml ([discord])".to_owned()
            })?;
            let token = std::env::var(&cfg.bot_token_env).map_err(|_| {
                format!(
                    "Discord bot token env var `{}` is not set",
                    cfg.bot_token_env
                )
            })?;
            let token = token.trim();
            if token.is_empty() {
                return Err(format!(
                    "Discord bot token env var `{}` is empty",
                    cfg.bot_token_env
                ));
            }
            let channel_id = chat_id_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| cfg.allowed_channel_ids.first().cloned())
                .ok_or_else(|| {
                    "No Discord channel_id supplied and discord.allowed_channel_ids is empty"
                        .to_owned()
                })?;

            let url = format!(
                "{}/channels/{}/messages",
                discord_base.trim_end_matches('/'),
                channel_id
            );
            let resp = client
                .post(&url)
                .header("Authorization", format!("Bot {token}"))
                .json(&json!({
                    "content": truncate_chars(recap, 1950),
                }))
                .send()
                .await
                .map_err(|err| format!("Discord HTTP request failed: {err}"))?;
            if resp.status().is_success() {
                Ok((
                    format!(
                        "Handed off recap to Discord channel `{channel_id}`; the channel now continues this session."
                    ),
                    channel_id,
                ))
            } else {
                Err(format!(
                    "Discord API returned HTTP {}",
                    resp.status().as_u16()
                ))
            }
        }
    }
}

fn format_compact_transcript(
    events: &[SessionEvent],
    max_entries: usize,
    max_chars: usize,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    for ev in events {
        match &ev.payload {
            EventPayload::UserMessage {
                text, attachments, ..
            } => {
                let mut body = truncate_chars(text.trim(), 500);
                if !attachments.is_empty() {
                    let names = attachments
                        .iter()
                        .map(hespa_proto::Attachment::filename)
                        .collect::<Vec<_>>()
                        .join(", ");
                    if !body.is_empty() {
                        body.push(' ');
                    }
                    body.push_str(&format!("[Attachments: {names}]"));
                }
                lines.push(format!("User: {body}"));
            }
            EventPayload::AssistantText { text, .. } => {
                lines.push(format!("Assistant: {}", truncate_chars(text.trim(), 700)));
            }
            EventPayload::ToolCall { tool_name, .. } => {
                lines.push(format!("[Tool] {tool_name}"));
            }
            // Subagent steps are summarized by their `TaskFinished` line instead.
            EventPayload::TaskStarted { .. } => {
                lines.push(format!("[Task] {}", task_started_line(&ev.payload)));
            }
            EventPayload::TaskFinished {
                status, summary, ..
            } => {
                lines.push(format!(
                    "[Task {status}] {}",
                    truncate_chars(summary.trim(), 300)
                ));
            }
            EventPayload::SystemNotice { message } => {
                lines.push(format!("[Notice] {}", truncate_chars(message.trim(), 300)));
            }
            EventPayload::ContextCompacted {
                trigger,
                pre_tokens,
                post_tokens,
            } => {
                lines.push(format!(
                    "[Notice] {}",
                    hespa_proto::context_compacted_label(trigger, *pre_tokens, *post_tokens)
                ));
            }
            EventPayload::Error { message } => {
                lines.push(format!("[Error] {}", truncate_chars(message.trim(), 300)));
            }
            _ => {}
        }
    }
    let start = lines.len().saturating_sub(max_entries);
    let joined = lines[start..].join("\n\n");
    if joined.is_empty() {
        "(empty transcript)".to_owned()
    } else {
        truncate_chars(&joined, max_chars)
    }
}

fn render_markdown(bot: &Bot, session: &Session, events: &[SessionEvent]) -> String {
    let mut out = format!(
        "# {} — {}\n\n- Session ID: `{}`\n- Engine: `{}`\n- Exported: `{}`\n\n---\n\n",
        bot.name,
        session.title,
        session.id,
        bot.engine.as_str(),
        Utc::now().to_rfc3339()
    );
    let nested = SubagentSteps::collect(events);
    for ev in events {
        let ts = ev.ts.format("%Y-%m-%d %H:%M:%S UTC");
        match &ev.payload {
            EventPayload::UserMessage {
                text, attachments, ..
            } => {
                out.push_str(&format!("## User ({ts})\n\n"));
                if !text.trim().is_empty() {
                    out.push_str(&format!("{text}\n\n"));
                }
                if !attachments.is_empty() {
                    let list = attachments
                        .iter()
                        .map(|a| format!("`{}` ({})", a.filename(), a.media_type()))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("*Attachments: {list}*\n\n"));
                }
            }
            EventPayload::AssistantText { text, .. } => {
                out.push_str(&format!("## Assistant ({ts})\n\n{text}\n\n"));
            }
            EventPayload::ToolCall {
                tool_use_id,
                tool_name,
                input,
            } => {
                out.push_str(&format!(
                    "### Tool `{tool_name}` ({ts})\n\n```json\n{input}\n```\n\n"
                ));
                // A subagent's work is rendered right under the `Agent` call that spawned it.
                for step in nested.under(tool_use_id) {
                    render_markdown_subagent_step(&mut out, step);
                }
            }
            EventPayload::SubagentActivity {
                parent_tool_use_id, ..
            } if !nested.has_parent(parent_tool_use_id) => {
                // Parent call outside the exported range: keep the step in place.
                render_markdown_subagent_step(&mut out, ev);
            }
            EventPayload::ToolResult {
                content, is_error, ..
            } => {
                let tag = if *is_error {
                    "Tool Error"
                } else {
                    "Tool Result"
                };
                out.push_str(&format!("#### {tag} ({ts})\n\n```\n{content}\n```\n\n"));
            }
            EventPayload::TaskStarted { .. } => {
                out.push_str(&format!(
                    "> **Task started ({ts})**: {}\n\n",
                    task_started_line(&ev.payload)
                ));
            }
            EventPayload::TaskFinished {
                status, summary, ..
            } => {
                out.push_str(&format!(
                    "> **Task finished: {status} ({ts})**: {}\n\n",
                    summary.trim()
                ));
            }
            EventPayload::SystemNotice { message } => {
                out.push_str(&format!("> **Notice ({ts})**: {message}\n\n"));
            }
            EventPayload::ContextCompacted {
                trigger,
                pre_tokens,
                post_tokens,
            } => {
                out.push_str(&format!(
                    "> **{} ({ts})**\n\n",
                    hespa_proto::context_compacted_label(trigger, *pre_tokens, *post_tokens)
                ));
            }
            EventPayload::Error { message } => {
                out.push_str(&format!("> **Error ({ts})**: {message}\n\n"));
            }
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                out.push_str(&format!(
                    "> **Goal `{}` ({turns_used}/{max_turns})**: {detail}\n\n",
                    status.as_str()
                ));
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                out.push_str(&format!("> **Loop tick {tick}/{max_ticks}**: {detail}\n\n"));
            }
            EventPayload::Deliverables { files } => {
                let list = files
                    .iter()
                    .map(|f| format!("`{}` ({} bytes)", f.filename, f.size_bytes))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!("> **Deliverables**: {list}\n\n"));
            }
            EventPayload::TaskListUpdated { items } if !items.is_empty() => {
                out.push_str(&format!(
                    "> **Tasks {} ({ts})**\n",
                    hespa_proto::task_list_progress(items)
                ));
                for item in items {
                    out.push_str(&format!("> - {} {}\n", item.marker(), item.content));
                }
                out.push('\n');
            }
            EventPayload::ToolImage {
                file: Some(file),
                width,
                height,
                ..
            } => {
                out.push_str(&format!(
                    "> **Image ({ts})**: [{}](/deliverables/{})\n\n",
                    hespa_proto::tool_image_label(&file.filename, *width, *height),
                    file.id
                ));
            }
            _ => {}
        }
    }
    out
}

fn render_json(bot: &Bot, session: &Session, events: &[SessionEvent]) -> String {
    let doc = json!({
        "exported_at": Utc::now().to_rfc3339(),
        "bot": {
            "id": bot.id,
            "name": bot.name,
            "engine": bot.engine,
            "model": bot.model,
        },
        "session": session,
        "events": events,
    });
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".to_owned())
}

fn render_html(bot: &Bot, session: &Session, events: &[SessionEvent]) -> String {
    let title = escape_html(&format!("{} — {}", bot.name, session.title));
    let mut body = String::new();
    let nested = SubagentSteps::collect(events);
    for ev in events {
        let ts = ev.ts.format("%Y-%m-%d %H:%M:%S UTC");
        match &ev.payload {
            EventPayload::UserMessage {
                text, attachments, ..
            } => {
                let mut content = text.clone();
                if !attachments.is_empty() {
                    let list = attachments
                        .iter()
                        .map(|a| format!("[attachment: {} ({})]", a.filename(), a.media_type()))
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !content.is_empty() {
                        content.push('\n');
                    }
                    content.push_str(&list);
                }
                body.push_str(&format!(
                    "<article class=\"msg user\"><header>User · {ts}</header><pre>{}</pre></article>\n",
                    escape_html(&content)
                ));
            }
            EventPayload::AssistantText { text, .. } => {
                body.push_str(&format!(
                    "<article class=\"msg assistant\"><header>Assistant · {ts}</header><pre>{}</pre></article>\n",
                    escape_html(text)
                ));
            }
            EventPayload::ToolCall {
                tool_use_id,
                tool_name,
                input,
            } => {
                body.push_str(&format!(
                    "<article class=\"msg tool\"><header>Tool: {} · {ts}</header><pre>{}</pre></article>\n",
                    escape_html(tool_name),
                    escape_html(&input.to_string())
                ));
                for step in nested.under(tool_use_id) {
                    render_html_subagent_step(&mut body, step);
                }
            }
            EventPayload::SubagentActivity {
                parent_tool_use_id, ..
            } if !nested.has_parent(parent_tool_use_id) => {
                render_html_subagent_step(&mut body, ev);
            }
            EventPayload::TaskStarted { .. } => {
                body.push_str(&format!(
                    "<article class=\"msg notice\"><header>Task started · {ts}</header><pre>{}</pre></article>\n",
                    escape_html(&task_started_line(&ev.payload))
                ));
            }
            EventPayload::TaskFinished {
                status, summary, ..
            } => {
                body.push_str(&format!(
                    "<article class=\"msg notice\"><header>Task finished: {} · {ts}</header><pre>{}</pre></article>\n",
                    escape_html(status),
                    escape_html(summary.trim())
                ));
            }
            EventPayload::SystemNotice { message } | EventPayload::Error { message } => {
                body.push_str(&format!(
                    "<article class=\"msg notice\"><header>Notice · {ts}</header><pre>{}</pre></article>\n",
                    escape_html(message)
                ));
            }
            EventPayload::ContextCompacted {
                trigger,
                pre_tokens,
                post_tokens,
            } => {
                body.push_str(&format!(
                    "<article class=\"msg notice\"><header>{} · {ts}</header></article>\n",
                    escape_html(&hespa_proto::context_compacted_label(
                        trigger,
                        *pre_tokens,
                        *post_tokens
                    ))
                ));
            }
            EventPayload::TaskListUpdated { items } if !items.is_empty() => {
                let lines = items
                    .iter()
                    .map(|i| format!("{} {}", i.marker(), i.content))
                    .collect::<Vec<_>>()
                    .join("\n");
                body.push_str(&format!(
                    "<article class=\"msg notice\"><header>Tasks {} · {ts}</header><pre>{}</pre></article>\n",
                    hespa_proto::task_list_progress(items),
                    escape_html(&lines)
                ));
            }
            EventPayload::ToolImage {
                file: Some(file),
                width,
                height,
                ..
            } => {
                body.push_str(&format!(
                    "<article class=\"msg notice\"><header>Image · {ts}</header><pre>{}</pre></article>\n",
                    escape_html(&hespa_proto::tool_image_label(&file.filename, *width, *height))
                ));
            }
            _ => {}
        }
    }

    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
         <title>{title}</title>\n\
         <style>\n\
         body{{margin:0;background:#0e0f12;color:#e6e8ec;font:14px/1.55 -apple-system,BlinkMacSystemFont,'Inter',sans-serif;}}\n\
         main{{max-width:860px;margin:0 auto;padding:32px 20px;}}\n\
         h1{{font-size:20px;margin:0 0 6px;}}\n\
         .meta{{color:#8b919d;font-size:12px;margin-bottom:24px;}}\n\
         .msg{{border:1px solid #242730;background:#15171c;border-radius:10px;padding:12px 16px;margin-bottom:12px;}}\n\
         .msg.user{{border-color:#2f3a4f;background:#161b26;}}\n\
         .msg.tool{{background:#12141a;color:#aeb5c2;}}\n\
         .msg.subagent{{margin-left:24px;background:#12141a;color:#aeb5c2;border-style:dashed;}}\n\
         .msg header{{font-size:11px;text-transform:uppercase;letter-spacing:.04em;color:#8b919d;margin-bottom:6px;}}\n\
         pre{{margin:0;white-space:pre-wrap;word-break:break-word;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:13px;}}\n\
         </style>\n</head>\n<body>\n<main>\n<h1>{title}</h1>\n\
         <div class=\"meta\">Session {} · Engine {} · Exported {}</div>\n\
         {body}</main>\n</body>\n</html>\n",
        session.id,
        bot.engine.as_str(),
        Utc::now().to_rfc3339()
    )
}

/// Subagent steps indexed by the `Agent` tool call that spawned them, so exports can
/// render a subagent's work under its call instead of interleaved with the main thread.
struct SubagentSteps<'a> {
    by_parent: HashMap<&'a str, Vec<&'a SessionEvent>>,
    tool_call_ids: HashSet<&'a str>,
}

impl<'a> SubagentSteps<'a> {
    fn collect(events: &'a [SessionEvent]) -> Self {
        let mut by_parent: HashMap<&str, Vec<&SessionEvent>> = HashMap::new();
        let mut tool_call_ids = HashSet::new();
        for ev in events {
            match &ev.payload {
                EventPayload::SubagentActivity {
                    parent_tool_use_id, ..
                } => by_parent
                    .entry(parent_tool_use_id.as_str())
                    .or_default()
                    .push(ev),
                EventPayload::ToolCall { tool_use_id, .. } => {
                    tool_call_ids.insert(tool_use_id.as_str());
                }
                _ => {}
            }
        }
        Self {
            by_parent,
            tool_call_ids,
        }
    }

    fn under(&self, tool_use_id: &str) -> impl Iterator<Item = &&'a SessionEvent> {
        self.by_parent.get(tool_use_id).into_iter().flatten()
    }

    fn has_parent(&self, parent_tool_use_id: &str) -> bool {
        self.tool_call_ids.contains(parent_tool_use_id)
    }
}

/// One-line description of a `TaskStarted` event, e.g.
/// `Subagent Explore (background): List and read txt files`.
fn task_started_line(payload: &EventPayload) -> String {
    let EventPayload::TaskStarted {
        task_type,
        description,
        subagent_type,
        is_backgrounded,
        ..
    } = payload
    else {
        return String::new();
    };
    let kind = match subagent_type {
        Some(sub) => format!("Subagent {sub}"),
        None if task_type == "local_agent" => "Subagent".to_owned(),
        None if task_type == "local_bash" => "Shell task".to_owned(),
        None => format!("Task {task_type}"),
    };
    let mode = if *is_backgrounded {
        " (background)"
    } else {
        ""
    };
    let description = description.trim();
    if description.is_empty() {
        format!("{kind}{mode}")
    } else {
        format!("{kind}{mode}: {description}")
    }
}

fn quote_markdown(text: &str) -> String {
    text.lines()
        .map(|l| format!("> {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_markdown_subagent_step(out: &mut String, ev: &SessionEvent) {
    let EventPayload::SubagentActivity { event, .. } = &ev.payload else {
        return;
    };
    let ts = ev.ts.format("%Y-%m-%d %H:%M:%S UTC");
    let block = match event.as_ref() {
        EventPayload::AssistantText { text, .. } => {
            format!("**Subagent ({ts})**\n\n{text}")
        }
        EventPayload::ToolCall {
            tool_name, input, ..
        } => format!("**Subagent tool `{tool_name}` ({ts})**\n\n```json\n{input}\n```"),
        EventPayload::ToolResult {
            content, is_error, ..
        } => {
            let tag = if *is_error {
                "Subagent tool error"
            } else {
                "Subagent tool result"
            };
            format!("**{tag} ({ts})**\n\n```\n{content}\n```")
        }
        _ => return,
    };
    out.push_str(&quote_markdown(&block));
    out.push_str("\n\n");
}

fn render_html_subagent_step(body: &mut String, ev: &SessionEvent) {
    let EventPayload::SubagentActivity { event, .. } = &ev.payload else {
        return;
    };
    let ts = ev.ts.format("%Y-%m-%d %H:%M:%S UTC");
    let (header, content) = match event.as_ref() {
        EventPayload::AssistantText { text, .. } => ("Subagent".to_owned(), text.clone()),
        EventPayload::ToolCall {
            tool_name, input, ..
        } => (format!("Subagent tool: {tool_name}"), input.to_string()),
        EventPayload::ToolResult {
            content, is_error, ..
        } => (
            if *is_error {
                "Subagent tool error".to_owned()
            } else {
                "Subagent tool result".to_owned()
            },
            content.clone(),
        ),
        _ => return,
    };
    body.push_str(&format!(
        "<article class=\"msg subagent\"><header>{} · {ts}</header><pre>{}</pre></article>\n",
        escape_html(&header),
        escape_html(&content)
    ));
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if out.len() >= 48 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "session".to_owned()
    } else {
        out
    }
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn slack_handoff_posts_recap_and_reports_api_errors() {
        use std::sync::Arc;
        use tokio::sync::Mutex;

        let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
        let seen_srv = Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/api/chat.postMessage",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let seen = Arc::clone(&seen_srv);
                async move {
                    let bad = body["channel"] == "C_BAD";
                    seen.lock().await.push(body);
                    if bad {
                        axum::Json(json!({"ok": false, "error": "channel_not_found"}))
                    } else {
                        axum::Json(json!({"ok": true}))
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_else(|e| panic!("{e}"));
        let base = format!("http://{addr}/api");
        // Any variable that is always set stands in for the bot token (no env mutation).
        let cfg = SlackConfig {
            bot_token_env: "PATH".to_owned(),
            app_token_env: "UNUSED".to_owned(),
            allowed_channel_ids: vec!["C123".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let bases = ("http://unused", "http://unused", base.as_str());

        let (detail, chat) = deliver_handoff_with_bases(
            &client,
            HandoffTarget::Slack,
            None,
            "recap text",
            (None, None, Some(&cfg)),
            bases,
        )
        .await
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(chat, "C123");
        assert!(detail.contains("Slack channel `C123`"));
        assert_eq!(seen.lock().await[0]["text"], "recap text");

        let err = deliver_handoff_with_bases(
            &client,
            HandoffTarget::Slack,
            Some("C_BAD"),
            "recap",
            (None, None, Some(&cfg)),
            bases,
        )
        .await
        .err()
        .unwrap_or_default();
        assert_eq!(err, "Slack API error: channel_not_found");

        let missing = deliver_handoff_with_bases(
            &client,
            HandoffTarget::Slack,
            None,
            "recap",
            (None, None, None),
            bases,
        )
        .await;
        assert!(missing.is_err_and(|e| e.contains("[slack]")));
        server.abort();
    }
    use hespa_proto::{
        AuthMode, EngineKind, PermissionMode, ReasoningEffort, SessionKind, SessionStatus,
    };
    use uuid::Uuid;

    #[test]
    fn redact_secrets_catches_all_common_token_families() {
        let sample = "Keys:\n\
            anthropic=sk-ant-api03-1234567890abcdef123456\n\
            openai=sk-proj1234567890abcdef123456\n\
            gh=ghp_1234567890abcdefghij123456\n\
            ghpat=github_pat_1234567890abcdefghij123456\n\
            slack=xoxb-1234567890-abcdef123456\n\
            google=AIzaSyA1234567890abcdefghijklmno\n\
            aws=AKIAIOSFODNN7EXAMPLE\n\
            auth=Bearer secret_bearer_token_999\n\
            tg=123456789:ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef1234\n\
            dc=MTIzNDU2Nzg5MDEyMzQ1Njc4OTA.AbCdEf.1234567890abcdefghijklmnop\n\
            safe=hello-world";

        let (redacted, count) = redact_secrets(sample);
        assert_eq!(count, 10, "expected 10 secrets redacted, got:\n{redacted}");
        assert!(redacted.contains("Bearer [REDACTED]"));
        assert!(redacted.contains("safe=hello-world"));
        for needle in [
            "sk-ant-",
            "sk-proj",
            "ghp_",
            "github_pat_",
            "xoxb-",
            "AIza",
            "AKIA",
            "secret_bearer_token",
            "123456789:ABCD",
            "MTIzNDU2Nzg5",
        ] {
            assert!(
                !redacted.contains(needle),
                "leaked `{needle}` in redacted output"
            );
        }
    }

    #[test]
    fn export_renders_markdown_json_and_html_with_redaction() {
        let now = Utc::now();
        let bot = Bot {
            acp: None,
            id: Uuid::new_v4(),
            name: "coder".to_owned(),
            engine: EngineKind::ClaudeCode,
            model: Some("opus".to_owned()),
            effort: ReasoningEffort::High,
            auth_mode: AuthMode::Subscription,
            workspace_path: "/tmp/ws".to_owned(),
            persona: String::new(),
            permissions: PermissionMode::BypassPermissions,
            created_at: now,
            isolated_profile: None,
        };
        let session = Session {
            context: None,
            id: Uuid::new_v4(),
            bot_id: bot.id,
            kind: SessionKind::Main,
            engine_session_id: Uuid::new_v4(),
            title: "Main".to_owned(),
            status: SessionStatus::Idle,
            parent_id: None,
            worktree_path: None,
            unread_count: 0,
            parked: None,
            last_seq: 1,
            pinned: false,
            archived: false,
            created_at: now,
            updated_at: now,
        };
        let events = vec![SessionEvent {
            seq: 1,
            session_id: session.id,
            ts: now,
            payload: EventPayload::UserMessage {
                steered: false,
                delivery_id: Uuid::new_v4(),
                text: "Use token ghp_1234567890abcdefghij123456 <script>".to_owned(),
                attachments: Vec::new(),
                origin: None,
            },
        }];

        let (md_name, md, md_count) =
            export_session_transcript(&bot, &session, &events, ExportFormat::Markdown, true);
        assert!(md_name.ends_with(".md"));
        assert_eq!(md_count, 1);
        assert!(md.contains("[REDACTED]"));

        let (json_name, js, js_count) =
            export_session_transcript(&bot, &session, &events, ExportFormat::Json, true);
        assert!(json_name.ends_with(".json"));
        assert_eq!(js_count, 1);
        assert!(serde_json::from_str::<serde_json::Value>(&js).is_ok());

        let (html_name, html, html_count) =
            export_session_transcript(&bot, &session, &events, ExportFormat::Html, true);
        assert!(html_name.ends_with(".html"));
        assert_eq!(html_count, 1);
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("ghp_123456"));
    }

    fn sample_bot_and_session() -> (Bot, Session) {
        let now = Utc::now();
        let bot = Bot {
            acp: None,
            id: Uuid::new_v4(),
            name: "coder".to_owned(),
            engine: EngineKind::ClaudeCode,
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            workspace_path: "/tmp/ws".to_owned(),
            persona: String::new(),
            permissions: PermissionMode::BypassPermissions,
            created_at: now,
            isolated_profile: None,
        };
        let session = Session {
            context: None,
            id: Uuid::new_v4(),
            bot_id: bot.id,
            kind: SessionKind::Main,
            engine_session_id: Uuid::new_v4(),
            title: "Main".to_owned(),
            status: SessionStatus::Idle,
            parent_id: None,
            worktree_path: None,
            unread_count: 0,
            parked: None,
            last_seq: 0,
            pinned: false,
            archived: false,
            created_at: now,
            updated_at: now,
        };
        (bot, session)
    }

    #[test]
    fn export_renders_subagent_steps_under_agent_call_and_tasks_as_notices() {
        let (bot, session) = sample_bot_and_session();
        let nested = |event: EventPayload| EventPayload::SubagentActivity {
            parent_tool_use_id: "toolu_agent".to_owned(),
            event: Box::new(event),
        };
        let payloads = vec![
            EventPayload::ToolCall {
                tool_use_id: "toolu_agent".to_owned(),
                tool_name: "Agent".to_owned(),
                input: json!({"subagent_type": "Explore"}),
            },
            EventPayload::TaskStarted {
                task_id: "a1".to_owned(),
                tool_use_id: Some("toolu_agent".to_owned()),
                task_type: "local_agent".to_owned(),
                description: "List txt files".to_owned(),
                subagent_type: Some("Explore".to_owned()),
                is_backgrounded: true,
            },
            EventPayload::AssistantText {
                text: "Main thread keeps going".to_owned(),
                thinking_duration_ms: None,
            },
            nested(EventPayload::ToolCall {
                tool_use_id: "toolu_sub".to_owned(),
                tool_name: "Bash".to_owned(),
                input: json!({"command": "ls *.txt"}),
            }),
            nested(EventPayload::ToolResult {
                tool_use_id: "toolu_sub".to_owned(),
                content: "a.txt".to_owned(),
                is_error: false,
            }),
            nested(EventPayload::AssistantText {
                text: "Found a.txt\nsecond line".to_owned(),
                thinking_duration_ms: None,
            }),
            EventPayload::TaskFinished {
                task_id: "a1".to_owned(),
                tool_use_id: Some("toolu_agent".to_owned()),
                status: "completed".to_owned(),
                summary: "Found one file".to_owned(),
                output_file: None,
                usage: Default::default(),
            },
            // Orphan: its Agent call is outside the exported range.
            EventPayload::SubagentActivity {
                parent_tool_use_id: "toolu_elsewhere".to_owned(),
                event: Box::new(EventPayload::AssistantText {
                    text: "orphan step".to_owned(),
                    thinking_duration_ms: None,
                }),
            },
        ];
        let events: Vec<SessionEvent> = payloads
            .into_iter()
            .enumerate()
            .map(|(i, payload)| SessionEvent {
                seq: i as i64 + 1,
                session_id: session.id,
                ts: Utc::now(),
                payload,
            })
            .collect();

        let (_, md, _) =
            export_session_transcript(&bot, &session, &events, ExportFormat::Markdown, false);
        let pos = |needle: &str| {
            md.find(needle)
                .unwrap_or_else(|| panic!("`{needle}` missing in:\n{md}"))
        };
        assert!(pos("### Tool `Agent`") < pos("Subagent tool `Bash`"));
        assert!(pos("Subagent tool `Bash`") < pos("> Found a.txt\n> second line"));
        assert!(pos("> Found a.txt") < pos("## Assistant"));
        assert!(pos("**Task started") < pos("## Assistant"));
        assert!(md.contains("Subagent Explore (background): List txt files"));
        assert!(md.contains("**Task finished: completed"));
        assert!(md.contains("> orphan step"));
        assert_eq!(md.matches("Found a.txt").count(), 1);

        let (_, html, _) =
            export_session_transcript(&bot, &session, &events, ExportFormat::Html, false);
        assert_eq!(html.matches("class=\"msg subagent\"").count(), 4);
        assert!(html.find("Tool: Agent").unwrap() < html.find("Subagent tool: Bash").unwrap());
        assert!(html.contains("Task finished: completed"));

        // Compact recaps never carry subagent text as an answer line.
        let recap = build_handoff_recap(&bot, &session, &events);
        assert!(!recap.contains("Found a.txt"));
        assert!(recap.contains("[Task completed] Found one file"));
        assert!(recap.contains("[Task] Subagent Explore (background): List txt files"));
        assert!(recap.contains("Assistant: Main thread keeps going"));
    }
}
