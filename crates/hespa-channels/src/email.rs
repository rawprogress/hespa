//! Email bridge: IMAP inbound (IDLE or polling) from allowlisted senders, always untrusted,
//! and SMTP replies that stay in the sender's mail thread. No mail SDK: small hand-rolled
//! IMAP / SMTP clients over tokio + rustls, MIME parsing with `mail-parser`.
//!
//! # Setup
//!
//! ```toml
//! [email]
//! imap_host = "imap.example.org"     # imap_port = 993, imap_security = "tls"
//! smtp_host = "smtp.example.org"     # smtp_port = 465, smtp_security = "tls"
//! username = "hespa@example.org"
//! password_env = "HESPA_EMAIL_PASSWORD"   # or "secret:<ref>"
//! allowed_senders = ["alice@example.org", "@team.example.org"]
//! default_bot = "assistant"
//! trusted_authserv_id = "mx.example.org"  # see `Authentication-Results` in a received mail
//! ```
//!
//! - Use a dedicated mailbox for Hespa. Providers with two-factor authentication (Gmail,
//!   iCloud, Fastmail, Outlook, ...) need an **app password**; put it in an environment
//!   variable or a `secret:` reference, never in `config.toml`.
//! - Security modes: `tls` (implicit TLS, IMAPS 993 / SMTPS 465), `starttls` (IMAP 143 /
//!   submission 587; the bridge refuses servers that do not offer `STARTTLS`) and `none`,
//!   which is only accepted for loopback hosts (local relays, Proton Mail Bridge, test
//!   servers). Certificates are verified against the Mozilla root store.
//! - IMAP: `LOGIN` or `AUTHENTICATE PLAIN`, `SELECT mailbox`, new mail is found by a UID
//!   watermark stored in `<data_dir>/channels/email-state.json` (`{mailbox, uidvalidity,
//!   last_uid}`). On the first start (or after a `UIDVALIDITY` change) the watermark is set
//!   to the newest message: **existing mail is never answered**. The bridge uses `IDLE` when
//!   the server offers it (re-issued every 29 minutes) and polls every `poll_interval_secs`
//!   otherwise. Messages larger than 25 MiB are skipped. Handled messages are marked
//!   `\Seen`; everything else stays unread.
//! - SMTP: `AUTH PLAIN` (fallback `AUTH LOGIN`), one connection per message. Replies carry
//!   `In-Reply-To` / `References` (the mail client's thread), `Subject: Re: ...` and
//!   `Auto-Submitted: auto-replied` (RFC 3834). Inbox pushes and job deliveries
//!   (`deliver_to = "email:<addr>"`) are new mails with the subject `[Hespa] <title>`; Inbox
//!   pushes only go to addresses routed with `inbox = true` (`push_postfach = true`), never to
//!   every allowed sender.
//!
//! # Security model
//!
//! - **Mail content is untrusted.** Every mail thread gets its own daemon thread, created
//!   tainted (`untrusted: true`) and never a bot's Main session. In a tainted session the
//!   daemon allows only read-only and task-scoped Hespa MCP tools, and the engine never runs
//!   with `bypassPermissions` or `acceptEdits`: the bot asks before it runs commands or edits
//!   files (Needs-You), unless the operator sets `[email] trust_tools = true`. The mapping is
//!   kept in `<data_dir>/channels/email-threads.json`.
//! - **The allowlist is a filter, not authentication.** The `From` header is trivially
//!   spoofable, so `allowed_senders` only decides which mail is worth handing to a bot. Mail
//!   from anyone else is left unread and only logged at debug level.
//! - **No remote control by mail.** Permission prompts, questions and plan reviews are
//!   announced as "answer in the Hespa app"; only `/help` and `/status` work by mail.
//! - **No pairing.** Unknown senders never get a reply (no backscatter).
//! - **Sender authentication.** Mail is accepted only when it has exactly one `From`
//!   address and an `Authentication-Results` header written by `trusted_authserv_id` (the
//!   receiving server) reports `dmarc=pass` or a `dkim=pass` whose signing domain is aligned
//!   with the `From` domain; any `dmarc=fail` from that server drops it. Headers with other
//!   ids are ignored, since a sender can add those. Without a matching header the mail is
//!   dropped (fail closed). `require_authentication = false` turns this off for servers that
//!   do not authenticate mail; the allowlist is then only a `From` filter.
//! - **Loop protection.** Own mail, `Auto-Submitted` other than `no`, `Precedence:
//!   bulk|list|junk`, mailing lists (`List-Id`, `List-Unsubscribe`) and bounces
//!   (`MAILER-DAEMON`, `postmaster`, empty `Return-Path`) are ignored.
//! - Passwords and mail bodies are never logged; header values written by the bridge are
//!   stripped of CR / LF (header injection), and HTML replies never contain raw HTML or
//!   remote images from the bot's Markdown.
//!
//! # Limitations
//!
//! - Only `PLAIN` / `LOGIN` authentication (no OAuth2 / XOAUTH2).
//! - Charsets beyond UTF-8, UTF-16, ISO-8859-x, Windows-125x and a few others are decoded
//!   lossily (`mail-parser` without `encoding_rs`); non-ASCII mailbox names are not
//!   converted to modified UTF-7.
//! - Sender and recipient addresses must be plain ASCII (no SMTPUTF8 / internationalized
//!   addresses).
//! - Quoted reply history is stripped heuristically ("On ... wrote:", Outlook separators,
//!   `>` lines); inline answers between quotes lose the quoted context.
//! - One SMTP connection per message; no `PIPELINING` or `CHUNKING`. Deliverables are
//!   attached up to 18 MiB (base64 keeps the mail below the common 25 MiB limit).
//!
//! Everything platform-neutral (daemon connection, routing, threads, prompts, commands,
//! Inbox, retry queue, status) lives in [`crate::chat_core`].

#[path = "email_imap.rs"]
mod imap;
#[path = "email_net.rs"]
pub(crate) mod net;
#[path = "email_smtp.rs"]
mod smtp;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use hespa_proto::{ChannelKind, ChannelState, EmailConfig};
use mail_parser::{Message, MessageParser, MimeHeaders};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::chat_core::{
    self, ChatTransport, ConversationKey, CoreConfig, CoreHandle, InboundMedia, InboundMessage,
    MediaKind, OutboundFile, OutboundMessage, TextStyle, TransportCaps, channels_dir,
    write_private_file,
};
use crate::common::{inbound_attachment_dest, truncate_chars};
use crate::{BridgeOptions, ChannelError};

use imap::{IdleEvent, ImapClient};
use smtp::{Outgoing, SmtpSettings};

/// Characters per reply mail (one mail per turn; longer turns are split).
pub const EMAIL_CHUNK_LIMIT: usize = 100_000;

/// Largest deliverable attached to a mail (many providers cap messages at 25 MiB, and
/// base64 adds a third).
pub const EMAIL_MAX_UPLOAD_BYTES: u64 = 18 * 1024 * 1024;

/// Larger inbound messages are skipped.
const MAX_MAIL_BYTES: u32 = 25 * 1024 * 1024;

/// Body characters handed to the bot.
const MAX_BODY_CHARS: usize = 20_000;

/// Attachments taken from one mail.
const MAX_ATTACHMENTS: usize = 20;

/// `IDLE` is re-issued before the 30-minute server timeout (RFC 2177).
const IDLE_RENEW: Duration = Duration::from_secs(29 * 60);

/// Timeout of one IMAP / SMTP protocol step.
const IO_TIMEOUT: Duration = Duration::from_secs(60);

/// Reconnect backoff ladder (seconds).
const BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30, 60];

/// How long parsed attachments wait for the core's `download`.
const MEDIA_TTL: Duration = Duration::from_secs(30 * 60);

/// Message ids kept in `References` (the root plus the most recent ones).
const MAX_REFERENCES: usize = 20;

/// Characters of the subject in a thread title.
const TITLE_SUBJECT_CHARS: usize = 70;

const STATE_FILE: &str = "email-state.json";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// ============================================================================
// Watermark state
// ============================================================================

/// Persisted IMAP position: every UID up to `last_uid` has been handled (or skipped).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Watermark {
    pub(crate) mailbox: String,
    pub(crate) uidvalidity: u32,
    pub(crate) last_uid: u32,
}

fn state_path(data_dir: &Path) -> PathBuf {
    channels_dir(data_dir).join(STATE_FILE)
}

pub(crate) fn load_watermark(path: &Path) -> Option<Watermark> {
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub(crate) fn save_watermark(path: &Path, wm: &Watermark) {
    match serde_json::to_vec_pretty(wm) {
        Ok(bytes) => {
            if let Err(err) = write_private_file(path, &bytes) {
                warn!(path = %path.display(), error = %err, "failed to save the email watermark");
            }
        }
        Err(err) => warn!(error = %err, "failed to encode the email watermark"),
    }
}

/// The watermark to use after `SELECT`: the saved one when mailbox and `UIDVALIDITY` match,
/// otherwise a fresh one at `current_max` (existing mail is never answered). The flag tells
/// whether it changed (and must be saved).
pub(crate) fn resolve_watermark(
    saved: Option<Watermark>,
    mailbox: &str,
    uidvalidity: u32,
    current_max: u32,
) -> (Watermark, bool) {
    match saved {
        Some(wm) if wm.mailbox == mailbox && wm.uidvalidity == uidvalidity => (wm, false),
        _ => (
            Watermark {
                mailbox: mailbox.to_owned(),
                uidvalidity,
                last_uid: current_max,
            },
            true,
        ),
    }
}

// ============================================================================
// Threading
// ============================================================================

/// Threading data of a conversation, stored by the core as the opaque `reply_ref`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ThreadRef {
    /// Subject of the mail being answered.
    #[serde(rename = "s")]
    pub(crate) subject: String,
    /// Its `Message-ID` (our `In-Reply-To`).
    #[serde(rename = "m")]
    pub(crate) message_id: String,
    /// Our `References` (its references plus its own id).
    #[serde(rename = "r")]
    pub(crate) references: Vec<String>,
}

impl ThreadRef {
    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub(crate) fn decode(raw: &str) -> Option<Self> {
        serde_json::from_str(raw).ok()
    }
}

/// Root of a mail thread: the first `References` id, else `In-Reply-To`, else the mail's
/// own `Message-ID`.
pub(crate) fn conversation_root(
    references: &[String],
    in_reply_to: Option<&str>,
    message_id: &str,
) -> String {
    references
        .iter()
        .map(|r| smtp::clean_msg_id(r))
        .find(|r| !r.is_empty())
        .or_else(|| {
            in_reply_to
                .map(smtp::clean_msg_id)
                .filter(|r| !r.is_empty())
        })
        .unwrap_or_else(|| smtp::clean_msg_id(message_id))
}

/// Hespa thread key of a mail: the thread root plus the (lowercase) sender, so a second
/// allowlisted sender replying in the same mail thread gets a thread of its own and replies
/// never go to someone else.
pub(crate) fn conversation_key(root: &str, sender: &str) -> String {
    format!("{} {root}", sender.trim().to_ascii_lowercase())
}

/// `References` of a reply to a mail (RFC 5322 §3.6.4): its `References` (or its
/// `In-Reply-To`) plus its own id, bounded to the root and the newest ids.
pub(crate) fn reply_chain(
    references: &[String],
    in_reply_to: Option<&str>,
    message_id: &str,
) -> Vec<String> {
    let mut chain: Vec<String> = references
        .iter()
        .map(|r| smtp::clean_msg_id(r))
        .filter(|r| !r.is_empty())
        .collect();
    if chain.is_empty()
        && let Some(parent) = in_reply_to
            .map(smtp::clean_msg_id)
            .filter(|p| !p.is_empty())
    {
        chain.push(parent);
    }
    let own = smtp::clean_msg_id(message_id);
    if !own.is_empty() && chain.last() != Some(&own) {
        chain.push(own);
    }
    if chain.len() > MAX_REFERENCES {
        let tail = chain.split_off(chain.len() - (MAX_REFERENCES - 1));
        chain.truncate(1);
        chain.extend(tail);
    }
    chain
}

/// The subject without leading `Re:` / `Fwd:` / `Fw:` / `AW:` / `WG:` prefixes.
pub(crate) fn strip_subject_prefixes(subject: &str) -> String {
    const PREFIXES: &[&str] = &["re", "fwd", "fw", "aw", "wg", "sv", "antw"];
    let mut s = smtp::clean_header(subject);
    loop {
        let lower = s.to_ascii_lowercase();
        let mut cut = None;
        for p in PREFIXES {
            if let Some(rest) = lower.strip_prefix(p) {
                // `Re:`, `Re :`, `Re[2]:`
                let rest_trim = rest.trim_start();
                let after_counter = rest_trim
                    .strip_prefix('[')
                    .and_then(|r| r.split_once(']'))
                    .map_or(rest_trim, |(_, r)| r.trim_start());
                if let Some(after) = after_counter.strip_prefix(':') {
                    cut = Some(s.len() - after.len());
                    break;
                }
            }
        }
        match cut {
            Some(at) => s = s.get(at..).unwrap_or_default().trim().to_owned(),
            None => return s,
        }
    }
}

// ============================================================================
// Inbound parsing and filtering
// ============================================================================

/// One attachment of an inbound mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MailAttachment {
    pub(crate) filename: Option<String>,
    pub(crate) mime: String,
    pub(crate) kind: MediaKind,
    pub(crate) bytes: Vec<u8>,
}

/// An accepted inbound mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedMail {
    /// Lower-case sender address.
    pub(crate) from: String,
    pub(crate) from_name: Option<String>,
    pub(crate) subject: String,
    pub(crate) message_id: Option<String>,
    pub(crate) in_reply_to: Option<String>,
    pub(crate) references: Vec<String>,
    /// Body text with quoted history stripped.
    pub(crate) body: String,
    pub(crate) quotes_stripped: bool,
    pub(crate) body_truncated: bool,
    pub(crate) attachments: Vec<MailAttachment>,
    /// Notes about attachments that were not taken.
    pub(crate) notes: Vec<String>,
}

/// What to do with an inbound mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Accept(Box<ParsedMail>),
    /// Own mail, automated mail, mailing lists, bounces (reason).
    Ignore(&'static str),
    /// Sender outside `allowed_senders`.
    NotAllowed(String),
    /// The sender is not verified (more than one `From`, or `Authentication-Results`
    /// from the trusted server do not authenticate it) (sender, reason).
    Spoofed(String, String),
    Unparseable,
}

/// First raw value of header `name` (unfolded, trimmed).
fn raw_header(msg: &Message<'_>, name: &str) -> Option<String> {
    msg.headers_raw()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Loop protection: the reason to ignore automated mail, `None` for a person's mail.
pub(crate) fn automated_reason(msg: &Message<'_>, from: &str) -> Option<&'static str> {
    if let Some(v) = raw_header(msg, "Auto-Submitted") {
        let v = v.to_ascii_lowercase();
        let value = v.split(';').next().unwrap_or_default().trim();
        if !value.is_empty() && value != "no" {
            return Some("Auto-Submitted");
        }
    }
    if let Some(v) = raw_header(msg, "Precedence")
        && matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "bulk" | "list" | "junk"
        )
    {
        return Some("Precedence");
    }
    if raw_header(msg, "List-Id").is_some() || raw_header(msg, "List-Unsubscribe").is_some() {
        return Some("mailing list");
    }
    let local = from.rsplit_once('@').map_or(from, |(l, _)| l);
    if local.eq_ignore_ascii_case("mailer-daemon") || local.eq_ignore_ascii_case("postmaster") {
        return Some("bounce");
    }
    if let Some(rp) = raw_header(msg, "Return-Path")
        && rp
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            == "<>"
    {
        return Some("bounce");
    }
    None
}

/// All raw values of header `name` in document order (unfolded, trimmed).
fn raw_headers(msg: &Message<'_>, name: &str) -> Vec<String> {
    msg.headers_raw()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

/// One `method=result` entry of an `Authentication-Results` header with its properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthResult {
    pub(crate) method: String,
    pub(crate) result: String,
    /// `ptype.property=value` pairs, lower-cased (`header.from`, `header.d`, ...).
    pub(crate) props: Vec<(String, String)>,
}

impl AuthResult {
    fn prop(&self, name: &str) -> Option<&str> {
        self.props
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Parses an `Authentication-Results` value (RFC 8601) into its `authserv-id` and result
/// entries. Comments are dropped and everything is lower-cased.
pub(crate) fn parse_authentication_results(value: &str) -> (String, Vec<AuthResult>) {
    let mut cleaned = String::with_capacity(value.len());
    let mut depth = 0_u32;
    for c in value.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => cleaned.push(c.to_ascii_lowercase()),
            _ => {}
        }
    }
    let mut parts = cleaned.split(';');
    // `authserv-id [version]`.
    let authserv_id = parts
        .next()
        .and_then(|p| p.split_whitespace().next())
        .unwrap_or_default()
        .to_owned();
    let results = parts
        .filter_map(|part| {
            let mut tokens = part.split_whitespace();
            let (method, result) = tokens.next()?.split_once('=')?;
            let method = method.split('/').next().unwrap_or(method);
            let props = tokens
                .filter_map(|t| t.split_once('='))
                .map(|(k, v)| (k.to_owned(), v.trim_matches('"').to_owned()))
                .collect();
            Some(AuthResult {
                method: method.to_owned(),
                result: result.to_owned(),
                props,
            })
        })
        .collect();
    (authserv_id, results)
}

/// `true` when a DKIM signing domain `d` is aligned with the `From` domain: the same
/// domain, or a parent of it (relaxed alignment without a public-suffix list; a signer
/// must control `d` to sign for it).
fn dkim_aligned(d: &str, from_domain: &str) -> bool {
    let d = d.trim_start_matches('@').trim_end_matches('.');
    !d.is_empty()
        && d.contains('.')
        && (d == from_domain
            || from_domain
                .strip_suffix(d)
                .is_some_and(|rest| rest.ends_with('.')))
}

/// Checks that the receiving server (`authserv_id`) verified the `From` domain: an
/// `Authentication-Results` header from that server must report `dmarc=pass` or a
/// `dkim=pass` aligned with `from_domain`, and none of its headers may report
/// `dmarc=fail`. Headers from any other `authserv-id` are ignored (a sender can add
/// those). Returns the reason when the mail is not authenticated.
pub(crate) fn authentication_failure(
    headers: &[String],
    authserv_id: &str,
    from_domain: &str,
) -> Option<String> {
    let authserv_id = authserv_id.trim().to_ascii_lowercase();
    let from_domain = from_domain.trim().to_ascii_lowercase();
    let mut trusted = 0usize;
    let mut verified = false;
    for value in headers {
        let (id, results) = parse_authentication_results(value);
        if id != authserv_id {
            continue;
        }
        trusted += 1;
        for r in &results {
            let header_from = r.prop("header.from");
            match (r.method.as_str(), r.result.as_str()) {
                ("dmarc", "fail") => return Some("dmarc=fail".to_owned()),
                ("dmarc", "pass") if header_from.is_none_or(|d| d == from_domain) => {
                    verified = true;
                }
                ("dkim", "pass") => {
                    let d = r.prop("header.d").or_else(|| {
                        r.prop("header.i")
                            .and_then(|i| i.rsplit_once('@').map(|(_, d)| d))
                    });
                    if d.is_some_and(|d| dkim_aligned(d, &from_domain)) {
                        verified = true;
                    }
                }
                _ => {}
            }
        }
    }
    if verified {
        None
    } else if trusted == 0 {
        Some(format!("no Authentication-Results from `{authserv_id}`"))
    } else {
        Some("neither dmarc=pass nor an aligned dkim=pass".to_owned())
    }
}

/// Verbs of attribution lines ("On ... wrote:", "Am ... schrieb ...:") in common clients.
const WROTE: &[&str] = &[
    "wrote",
    "schrieb",
    "écrit",
    "escribió",
    "scritto",
    "schreef",
];

/// First words of attribution lines.
const ATTRIBUTION_STARTS: &[&str] = &["on ", "am ", "le ", "el ", "il ", "op "];

fn attribution_text(text: &str) -> bool {
    let l = text.trim().to_lowercase();
    ATTRIBUTION_STARTS.iter().any(|p| l.starts_with(p))
        && l.ends_with(':')
        && WROTE.iter().any(|w| l.contains(w))
}

/// An attribution line, possibly wrapped onto the next line.
fn is_attribution(line: &str, next: Option<&str>) -> bool {
    if attribution_text(line) {
        return true;
    }
    next.is_some_and(|n| {
        n.trim().chars().count() <= 80
            && !n.trim_start().starts_with('>')
            && attribution_text(&format!("{} {}", line.trim(), n.trim()))
    })
}

fn is_reply_separator(line: &str) -> bool {
    let t = line.trim().to_lowercase();
    (t.starts_with("-----") && t.contains("original message"))
        || (t.starts_with("-----") && t.contains("ursprüngliche nachricht"))
        || (t.chars().count() >= 20 && t.chars().all(|c| c == '_'))
}

/// Removes quoted reply history: everything from an attribution line ("On ... wrote:") or
/// an Outlook separator on, plus `>` quoted lines. Returns the text and whether anything
/// was removed.
pub(crate) fn strip_quoted(body: &str) -> (String, bool) {
    let lines: Vec<&str> = body.lines().collect();
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    let mut stripped = false;
    for (i, line) in lines.iter().enumerate() {
        let next = lines.get(i + 1).copied();
        if is_attribution(line, next) || is_reply_separator(line) {
            stripped = true;
            break;
        }
        if line.trim_start().starts_with('>') {
            stripped = true;
            continue;
        }
        kept.push(line);
    }
    let text = kept.join("\n");
    (text.trim().to_owned(), stripped)
}

fn message_ids(value: &mail_parser::HeaderValue<'_>) -> Vec<String> {
    let raw: Vec<String> = if let Some(list) = value.as_text_list() {
        list.iter().map(|s| s.to_string()).collect()
    } else if let Some(text) = value.as_text() {
        text.split_whitespace().map(str::to_owned).collect()
    } else {
        Vec::new()
    };
    raw.iter()
        .map(|id| smtp::clean_msg_id(id))
        .filter(|id| !id.is_empty())
        .collect()
}

fn media_kind(mime: &str) -> MediaKind {
    // Audio files are plain attachments by mail (no voice notes / transcription).
    if mime.starts_with("image/") {
        MediaKind::Image
    } else {
        MediaKind::File
    }
}

/// Parses and filters one raw mail (in the documented order: own address, loop protection,
/// allowlist, `Authentication-Results`).
pub(crate) fn evaluate(raw: &[u8], config: &EmailConfig) -> Verdict {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return Verdict::Unparseable;
    };
    let Some(sender) = msg.from().and_then(|a| a.first()) else {
        return Verdict::Ignore("no From address");
    };
    let from = sender
        .address()
        .map(|a| a.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if !smtp::valid_address(&from) {
        return Verdict::Ignore("invalid From address");
    }
    // One sender only: verifiers and this bridge could otherwise judge different ones.
    let from_headers = raw_headers(&msg, "From").len();
    let from_addresses = msg.from().map_or(0, |a| a.iter().count());
    if from_headers != 1 || from_addresses != 1 {
        return Verdict::Spoofed(
            from,
            format!("{from_headers} From header(s) with {from_addresses} address(es)"),
        );
    }
    let own = config.from_address().trim().to_ascii_lowercase();
    let user = config.username.trim().to_ascii_lowercase();
    if from == own || from == user {
        return Verdict::Ignore("own message");
    }
    if let Some(reason) = automated_reason(&msg, &from) {
        return Verdict::Ignore(reason);
    }
    if !config.sender_allowed(&from) {
        return Verdict::NotAllowed(from);
    }
    if config.require_authentication {
        let Some(authserv_id) = config.authserv_id() else {
            return Verdict::Spoofed(from, "`trusted_authserv_id` is not set".to_owned());
        };
        let domain = from.rsplit_once('@').map(|(_, d)| d).unwrap_or_default();
        let headers = raw_headers(&msg, "Authentication-Results");
        if let Some(reason) = authentication_failure(&headers, authserv_id, domain) {
            return Verdict::Spoofed(from, reason);
        }
    }

    let from_name = sender
        .name()
        .map(smtp::clean_header)
        .filter(|n| !n.is_empty());
    let subject = smtp::clean_header(msg.subject().unwrap_or_default());
    let message_id = msg
        .message_id()
        .map(smtp::clean_msg_id)
        .filter(|id| !id.is_empty());
    let in_reply_to = message_ids(msg.in_reply_to()).into_iter().next();
    let references = message_ids(msg.references());
    let full_body = msg.body_text(0).map(|b| b.into_owned()).unwrap_or_default();
    let (body, quotes_stripped) = strip_quoted(&full_body);
    let body_truncated = body.chars().count() > MAX_BODY_CHARS;
    let body = if body_truncated {
        truncate_chars(&body, MAX_BODY_CHARS)
    } else {
        body
    };

    let mut attachments = Vec::new();
    let mut notes = Vec::new();
    for part in msg.attachments() {
        let ct = part.content_type();
        let mime = ct.map_or_else(
            || "application/octet-stream".to_owned(),
            |ct| {
                format!("{}/{}", ct.ctype(), ct.subtype().unwrap_or("octet-stream"))
                    .to_ascii_lowercase()
            },
        );
        let filename = part
            .attachment_name()
            .map(smtp::clean_header)
            .filter(|n| !n.is_empty())
            .or_else(|| (mime == "message/rfc822").then(|| "message.eml".to_owned()));
        let bytes = part.contents();
        if bytes.is_empty() {
            continue;
        }
        if attachments.len() >= MAX_ATTACHMENTS {
            notes.push(format!(
                "{} was not taken (more than {MAX_ATTACHMENTS} attachments).",
                filename.as_deref().unwrap_or("An attachment")
            ));
            continue;
        }
        attachments.push(MailAttachment {
            kind: media_kind(&mime),
            filename,
            mime,
            bytes: bytes.to_vec(),
        });
    }

    Verdict::Accept(Box::new(ParsedMail {
        from,
        from_name,
        subject,
        message_id,
        in_reply_to,
        references,
        body,
        quotes_stripped,
        body_truncated,
        attachments,
        notes,
    }))
}

/// The text handed to the bot: a short header and the body. A lone `/help` or `/status`
/// command line is passed on as is. Mail never picks a bot by `@name`: untrusted content
/// always goes to the bot configured for the channel (`default_bot` or a route), so a
/// forged sender cannot reach a more privileged bot.
pub(crate) fn compose_text(mail: &ParsedMail) -> String {
    let first_line = mail.body.lines().next().unwrap_or_default().trim();
    if mail.attachments.is_empty() && chat_core::parse_command(first_line).is_some() {
        return first_line.to_owned();
    }
    let body = mail.body.clone();
    let from = match &mail.from_name {
        Some(name) => format!("{name} <{}>", mail.from),
        None => mail.from.clone(),
    };
    let mut text = String::new();
    text.push_str(&format!("From: {from}\n"));
    let shown_subject = if mail.subject.is_empty() {
        "(no subject)"
    } else {
        mail.subject.as_str()
    };
    text.push_str(&format!("Subject: {shown_subject}\n\n"));
    if body.trim().is_empty() {
        text.push_str("(no text)");
    } else {
        text.push_str(body.trim());
    }
    if mail.body_truncated {
        text.push_str("\n\n[Message truncated.]");
    }
    if mail.quotes_stripped {
        text.push_str("\n\n[Quoted reply history removed.]");
    }
    for note in &mail.notes {
        text.push_str("\n[");
        text.push_str(note);
        text.push(']');
    }
    text
}

/// Thread title of a mail: `Email: <subject without Re:/Fwd:>`.
pub(crate) fn thread_title(subject: &str) -> String {
    let s = strip_subject_prefixes(subject);
    let s = if s.is_empty() {
        "(no subject)"
    } else {
        s.as_str()
    };
    format!("Email: {}", truncate_chars(s, TITLE_SUBJECT_CHARS))
}

/// Builds the core message for an accepted mail. `fallback_id` stands in for a missing
/// `Message-ID`. Attachments are parked in `media` until the core downloads them.
pub(crate) fn to_inbound(
    mail: ParsedMail,
    fallback_id: &str,
    media: &MediaStore,
) -> InboundMessage {
    let message_id = mail
        .message_id
        .clone()
        .unwrap_or_else(|| fallback_id.to_owned());
    let root = conversation_root(&mail.references, mail.in_reply_to.as_deref(), &message_id);
    let reply_ref = ThreadRef {
        subject: mail.subject.clone(),
        message_id: message_id.clone(),
        references: reply_chain(&mail.references, mail.in_reply_to.as_deref(), &message_id),
    };
    let text = compose_text(&mail);
    let media_items = mail
        .attachments
        .into_iter()
        .map(|a| {
            let size = a.bytes.len() as u64;
            InboundMedia {
                kind: a.kind,
                source: media.put(a.bytes),
                filename: a.filename,
                mime_type: Some(a.mime),
                size: Some(size),
            }
        })
        .collect();
    InboundMessage {
        chat: mail.from.clone(),
        sender: Some(mail.from.clone()),
        sender_name: mail.from_name.clone(),
        is_dm: true,
        text,
        media: media_items,
        message_ref: Some(message_id),
        reply_to_ref: mail.in_reply_to.clone(),
        conversation: Some(ConversationKey {
            key: conversation_key(&root, &mail.from),
            title: thread_title(&mail.subject),
            reply_ref: Some(reply_ref.encode()),
        }),
        untrusted: true,
        ..InboundMessage::default()
    }
}

// ============================================================================
// Transport
// ============================================================================

/// Attachment bytes parsed from a mail, waiting for the core's `download`.
#[derive(Debug, Default)]
pub(crate) struct MediaStore {
    items: Mutex<HashMap<String, (Instant, Vec<u8>)>>,
}

impl MediaStore {
    pub(crate) fn put(&self, bytes: Vec<u8>) -> String {
        let key = format!("email-media:{}", Uuid::new_v4().simple());
        let mut items = lock(&self.items);
        let now = Instant::now();
        items.retain(|_, (at, _)| now.saturating_duration_since(*at) < MEDIA_TTL);
        items.insert(key.clone(), (now, bytes));
        key
    }

    pub(crate) fn take(&self, key: &str) -> Option<Vec<u8>> {
        lock(&self.items).remove(key).map(|(_, b)| b)
    }
}

/// SMTP side of the bridge.
pub(crate) struct EmailTransport {
    smtp: SmtpSettings,
    from_name: String,
    from_addr: String,
    from_domain: String,
    allow_config: EmailConfig,
    pub(crate) media: MediaStore,
}

impl std::fmt::Debug for EmailTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailTransport")
            .field("smtp", &self.smtp)
            .field("from_addr", &self.from_addr)
            .finish_non_exhaustive()
    }
}

impl EmailTransport {
    fn new(config: &EmailConfig, password: &str) -> Self {
        let from_addr = config.from_address().trim().to_owned();
        let from_domain = from_addr
            .rsplit_once('@')
            .map_or("localhost", |(_, d)| d)
            .to_ascii_lowercase();
        Self {
            smtp: SmtpSettings {
                host: config.smtp_host.trim().to_owned(),
                port: config.smtp_port,
                security: config.smtp_security,
                username: config.username.trim().to_owned(),
                password: password.to_owned(),
                helo: from_domain.clone(),
                timeout: IO_TIMEOUT,
            },
            from_name: config.from_name.clone(),
            from_addr,
            from_domain,
            allow_config: config.clone(),
            media: MediaStore::default(),
        }
    }

    /// Sends one mail to `chat`: a threaded reply when `reply_to` carries a [`ThreadRef`],
    /// a new `[Hespa] <title>` mail otherwise. Returns the new `Message-ID`.
    async fn deliver(
        &self,
        chat: &str,
        reply_to: Option<&str>,
        title: Option<&str>,
        text: &str,
        attachment: Option<&OutboundFile>,
    ) -> Result<Option<String>, ChannelError> {
        let to = chat.trim();
        if !smtp::valid_address(to) {
            return Err(ChannelError::Config(format!(
                "invalid email recipient address {to:?}"
            )));
        }
        let thread = reply_to.and_then(ThreadRef::decode);
        let message_id = format!("{}@{}", Uuid::new_v4().simple(), self.from_domain);
        let (subject, in_reply_to, references, auto_submitted) = match &thread {
            Some(t) => {
                let s = strip_subject_prefixes(&t.subject);
                let s = if s.is_empty() {
                    "(no subject)".to_owned()
                } else {
                    s
                };
                (
                    format!("Re: {s}"),
                    Some(t.message_id.as_str()),
                    t.references.clone(),
                    "auto-replied",
                )
            }
            None => {
                let t = title.map(smtp::clean_header).unwrap_or_default();
                let t = t.strip_prefix("[Hespa]").unwrap_or(&t).trim().to_owned();
                let t = if t.is_empty() {
                    "Message from Hespa".to_owned()
                } else {
                    t
                };
                (format!("[Hespa] {t}"), None, Vec::new(), "auto-generated")
            }
        };
        let data = smtp::build_message(&Outgoing {
            from_name: &self.from_name,
            from_addr: &self.from_addr,
            to,
            subject: &subject,
            message_id: &message_id,
            in_reply_to,
            references: &references,
            auto_submitted,
            date: Utc::now(),
            text,
            attachment,
        });
        smtp::send_mail(&self.smtp, &self.from_addr, to, &data).await?;
        Ok(Some(message_id))
    }
}

impl ChatTransport for EmailTransport {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Email
    }

    fn caps(&self) -> TransportCaps {
        TransportCaps {
            style: TextStyle::Markdown,
            chunk_limit: EMAIL_CHUNK_LIMIT,
            max_upload_bytes: EMAIL_MAX_UPLOAD_BYTES,
            pairing: false,
            remote_control: false,
            reply_per_turn: true,
            // Replies already thread via In-Reply-To / References (conversation reply refs).
            quote_replies: false,
        }
    }

    fn is_direct_chat(&self, _chat: &str) -> bool {
        // Inbox pushes only go to addresses routed with `inbox = true`.
        false
    }

    fn chat_allowed(&self, chat: &str, allowlist: &[String]) -> bool {
        let mut cfg = self.allow_config.clone();
        cfg.allowed_senders = allowlist.to_vec();
        cfg.sender_allowed(chat)
    }

    async fn send(&self, message: OutboundMessage) -> Result<Option<String>, ChannelError> {
        self.deliver(
            &message.chat,
            message.reply_to.as_deref(),
            message.title.as_deref(),
            &message.text,
            None,
        )
        .await
    }

    async fn send_file(
        &self,
        chat: String,
        reply_to: Option<String>,
        file: OutboundFile,
    ) -> Result<Option<String>, ChannelError> {
        if file.bytes.len() as u64 > EMAIL_MAX_UPLOAD_BYTES {
            return Err(ChannelError::Email(format!(
                "{} is too large to send by mail",
                file.filename
            )));
        }
        let text = file
            .caption
            .clone()
            .filter(|c| !c.trim().is_empty())
            .unwrap_or_else(|| format!("Attached: {}", file.filename));
        let title = format!("File: {}", file.filename);
        self.deliver(&chat, reply_to.as_deref(), Some(&title), &text, Some(&file))
            .await
    }

    async fn download(
        &self,
        media: InboundMedia,
        dest_dir: PathBuf,
    ) -> Result<(PathBuf, u64), ChannelError> {
        let bytes = self.media.take(&media.source).ok_or_else(|| {
            ChannelError::Email("the attachment is no longer available".to_owned())
        })?;
        let path =
            inbound_attachment_dest(&dest_dir, "email", media.filename.as_deref(), "attachment");
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&path, &bytes).await?;
        Ok((path, bytes.len() as u64))
    }
}

// ============================================================================
// Bridge entry point and IMAP receive loop
// ============================================================================

fn validate(config: &EmailConfig, password: &str) -> Result<(), ChannelError> {
    net::check_security("IMAP", &config.imap_host, config.imap_security)?;
    net::check_security("SMTP", &config.smtp_host, config.smtp_security)?;
    if config.username.trim().is_empty() {
        return Err(ChannelError::Config("email username is empty".to_owned()));
    }
    if password.is_empty() {
        return Err(ChannelError::Config(format!(
            "email password is empty (set `{}`)",
            config.password_env
        )));
    }
    if !smtp::valid_address(config.from_address().trim()) {
        return Err(ChannelError::Config(
            "email from_address (or username) must be a plain email address".to_owned(),
        ));
    }
    if config.mailbox.trim().is_empty() {
        return Err(ChannelError::Config("email mailbox is empty".to_owned()));
    }
    if config.default_bot.trim().is_empty() {
        return Err(ChannelError::Config(
            "email default_bot is empty".to_owned(),
        ));
    }
    if config.require_authentication && config.authserv_id().is_none() {
        return Err(ChannelError::Config(
            "email trusted_authserv_id is not set: copy the id your mail server writes at the \
             start of `Authentication-Results` (e.g. `mx.example.org`), or set \
             require_authentication = false"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Runs the bridge until a fatal error (`password` is the resolved IMAP/SMTP password).
pub(crate) async fn run(
    options: BridgeOptions,
    config: EmailConfig,
    password: String,
) -> Result<(), ChannelError> {
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    run_with(options, config, password, shutdown_rx).await
}

/// [`run`] with a shutdown signal.
pub(crate) async fn run_with(
    options: BridgeOptions,
    config: EmailConfig,
    password: String,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<(), ChannelError> {
    validate(&config, &password)?;
    let transport = Arc::new(EmailTransport::new(&config, &password));

    let mut core = CoreConfig::new(ChannelKind::Email, &options, config.default_bot.clone());
    core.allowed_chats = config
        .allowed_senders
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    core.allowed_user_ids = Vec::new();
    core.push_postfach = config.push_postfach;
    core.voice = None;

    let (handle, events) = chat_core::channel();
    let receiver = Receiver {
        transport: Arc::clone(&transport),
        handle,
        state_path: state_path(&options.data_dir),
        config,
        password,
    };
    let recv_task = tokio::spawn(receiver.run(shutdown_rx.clone()));
    let result = chat_core::run_until(core, transport, events, shutdown_rx).await;
    recv_task.abort();
    result
}

async fn sleep_or_shutdown(delay: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => *shutdown_rx.borrow(),
        res = shutdown_rx.changed() => res.is_err() || *shutdown_rx.borrow(),
    }
}

fn backoff(idx: &mut usize) -> Duration {
    let last = BACKOFF_SECS.len().saturating_sub(1);
    let secs = BACKOFF_SECS.get((*idx).min(last)).copied().unwrap_or(60);
    *idx = (*idx + 1).min(last);
    Duration::from_secs(secs)
}

/// The IMAP side: connects, keeps the watermark and feeds accepted mail to the core.
struct Receiver {
    transport: Arc<EmailTransport>,
    handle: CoreHandle,
    config: EmailConfig,
    password: String,
    state_path: PathBuf,
}

/// How a session ended without an error.
enum SessionEnd {
    /// The core is gone.
    CoreClosed,
}

impl Receiver {
    async fn run(self, mut shutdown_rx: watch::Receiver<bool>) {
        self.handle
            .account(self.config.from_address().trim().to_owned())
            .await;
        let mut attempt = 0;
        loop {
            match self.session(&mut attempt).await {
                Ok(SessionEnd::CoreClosed) => return,
                Err(err @ ChannelError::Config(_)) => {
                    warn!(error = %err, "email bridge stopped");
                    self.handle.fatal(err).await;
                    return;
                }
                Err(err) => {
                    warn!(error = %err, "email IMAP connection failed; reconnecting");
                    let wait = err.retry_after().unwrap_or_else(|| backoff(&mut attempt));
                    if !self
                        .handle
                        .status(ChannelState::Degraded, Some(format!("IMAP: {err}")))
                        .await
                    {
                        return;
                    }
                    if sleep_or_shutdown(wait, &mut shutdown_rx).await {
                        return;
                    }
                }
            }
        }
    }

    async fn session(&self, attempt: &mut usize) -> Result<SessionEnd, ChannelError> {
        let cfg = &self.config;
        let mut imap =
            ImapClient::connect(&cfg.imap_host, cfg.imap_port, cfg.imap_security, IO_TIMEOUT)
                .await?;
        imap.login(cfg.username.trim(), &self.password).await?;
        let mailbox = cfg.mailbox.trim();
        let info = imap.select(mailbox).await?;
        let current_max = match info.uidnext {
            Some(next) => next.saturating_sub(1),
            None => imap.highest_uid(info.exists).await?,
        };
        let (mut wm, changed) = resolve_watermark(
            load_watermark(&self.state_path),
            mailbox,
            info.uidvalidity,
            current_max,
        );
        if changed {
            info!(
                mailbox,
                last_uid = wm.last_uid,
                "email watermark initialized; existing mail is not answered"
            );
            save_watermark(&self.state_path, &wm);
        }
        if !self.handle.status(ChannelState::Connected, None).await {
            return Ok(SessionEnd::CoreClosed);
        }
        *attempt = 0;
        let idle = imap.has_cap("IDLE");
        let poll = Duration::from_secs(cfg.poll_interval_secs.max(1));
        loop {
            imap.take_mailbox_changed();
            if !self.check_new(&mut imap, &mut wm).await? || self.handle.is_closed() {
                imap.logout().await;
                return Ok(SessionEnd::CoreClosed);
            }
            if imap.take_mailbox_changed() {
                // New mail arrived while the batch was handled: check again before IDLE.
                continue;
            }
            if idle {
                let (tag, pending) = imap.idle_start().await?;
                let event = if pending {
                    IdleEvent::NewMail
                } else {
                    imap.idle_wait(IDLE_RENEW).await?
                };
                imap.idle_done(&tag).await?;
                debug!(?event, "email IDLE finished");
            } else {
                tokio::time::sleep(poll).await;
                imap.noop().await?;
            }
        }
    }

    /// Fetches and handles every message above the watermark. `false` once the core is gone.
    async fn check_new(
        &self,
        imap: &mut ImapClient,
        wm: &mut Watermark,
    ) -> Result<bool, ChannelError> {
        if wm.last_uid == u32::MAX {
            return Ok(true);
        }
        let start = wm.last_uid + 1;
        let candidates = imap.uids_since(start).await?;
        for item in candidates {
            let uid = item.uid;
            if uid <= wm.last_uid {
                continue;
            }
            let message = if item.size.is_some_and(|s| s > MAX_MAIL_BYTES) {
                warn!(uid, "skipping an email larger than 25 MiB");
                None
            } else {
                match imap.fetch_message(uid).await? {
                    Some(fetched) => fetched.body.and_then(|raw| self.accept(&raw, wm, uid)),
                    None => None,
                }
            };
            // Advance first: a crash after the hand-off must not answer the mail twice.
            wm.last_uid = uid;
            save_watermark(&self.state_path, wm);
            if let Some(message) = message {
                if !self.handle.message(message).await {
                    return Ok(false);
                }
                imap.mark_seen(uid).await?;
            }
        }
        Ok(true)
    }

    /// Filters one mail; the message for the core when it is accepted.
    fn accept(&self, raw: &[u8], wm: &Watermark, uid: u32) -> Option<InboundMessage> {
        if raw.len() > MAX_MAIL_BYTES as usize {
            warn!(uid, "skipping an email larger than 25 MiB");
            return None;
        }
        match evaluate(raw, &self.config) {
            Verdict::Accept(mail) => {
                info!(uid, from = %mail.from, "email accepted");
                let fallback = format!("{}.{uid}.hespa@{}", wm.uidvalidity, "invalid");
                Some(to_inbound(*mail, &fallback, &self.transport.media))
            }
            Verdict::Ignore(reason) => {
                debug!(uid, reason, "ignoring email");
                None
            }
            Verdict::NotAllowed(from) => {
                debug!(uid, %from, "ignoring email from a sender outside allowed_senders");
                None
            }
            Verdict::Spoofed(from, reason) => {
                warn!(uid, %from, %reason, "dropping email: the sender is not authenticated");
                None
            }
            Verdict::Unparseable => {
                warn!(uid, "dropping an email that could not be parsed");
                None
            }
        }
    }
}

#[cfg(test)]
#[path = "email_tests.rs"]
mod tests;
