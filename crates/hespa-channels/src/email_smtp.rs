//! Minimal SMTP submission client (RFC 5321 subset: `EHLO`, `STARTTLS`, `AUTH PLAIN` /
//! `AUTH LOGIN`, `MAIL FROM`, `RCPT TO`, `DATA`, `QUIT`) and the RFC 5322 / MIME message
//! builder used for replies, Inbox pushes and deliverables.

use std::fmt::Write as _;
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use hespa_proto::MailSecurity;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use uuid::Uuid;

use super::net::Conn;
use crate::ChannelError;
use crate::chat_core::OutboundFile;

/// Suggested retry delay after a temporary (rate-limit-like) SMTP refusal.
const SMTP_RETRY_AFTER_SECS: f64 = 60.0;

/// Connection settings of the SMTP server.
#[derive(Clone)]
pub(crate) struct SmtpSettings {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) security: MailSecurity,
    pub(crate) username: String,
    pub(crate) password: String,
    /// Domain announced in `EHLO`.
    pub(crate) helo: String,
    pub(crate) timeout: Duration,
}

impl std::fmt::Debug for SmtpSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpSettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish_non_exhaustive()
    }
}

/// One SMTP reply (code plus text lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) code: u16,
    pub(crate) lines: Vec<String>,
}

impl Reply {
    fn text(&self) -> String {
        self.lines.join(" ")
    }
}

/// Maps a failed reply: `421` / `450` / `451` / `452` are rate-limit-like (retry later),
/// other `4xx` are temporary [`ChannelError::Email`], `5xx` are permanent
/// [`ChannelError::Rejected`] (dead-lettered without retries).
pub(crate) fn reply_error(stage: &str, reply: &Reply) -> ChannelError {
    let text = reply.text();
    match reply.code {
        421 | 450 | 451 | 452 => ChannelError::RateLimited {
            service: "SMTP",
            description: format!("{stage}: {} {text}", reply.code),
            retry_after_secs: Some(SMTP_RETRY_AFTER_SECS),
        },
        400..=499 => ChannelError::Email(format!(
            "SMTP {stage} temporarily failed: {} {text}",
            reply.code
        )),
        _ => ChannelError::Rejected {
            service: "SMTP",
            description: format!("{stage}: {} {text}", reply.code),
        },
    }
}

async fn read_reply(conn: &mut Conn) -> Result<Reply, ChannelError> {
    let mut lines = Vec::new();
    loop {
        let line = conn.read_line().await?;
        let line = String::from_utf8_lossy(&line).into_owned();
        let code = line
            .get(..3)
            .and_then(|c| c.parse::<u16>().ok())
            .ok_or_else(|| ChannelError::Email("malformed SMTP reply".to_owned()))?;
        let more = line.as_bytes().get(3) == Some(&b'-');
        lines.push(line.get(4..).unwrap_or_default().to_owned());
        if !more {
            return Ok(Reply { code, lines });
        }
    }
}

async fn command(conn: &mut Conn, line: &str) -> Result<Reply, ChannelError> {
    conn.write_all(format!("{line}\r\n").as_bytes()).await?;
    read_reply(conn).await
}

async fn expect(
    conn: &mut Conn,
    line: &str,
    stage: &str,
    ok: &[u16],
) -> Result<Reply, ChannelError> {
    let reply = command(conn, line).await?;
    if ok.contains(&reply.code) {
        Ok(reply)
    } else {
        Err(reply_error(stage, &reply))
    }
}

/// `EHLO` extensions (upper-cased keyword lines).
async fn ehlo(conn: &mut Conn, helo: &str) -> Result<Vec<String>, ChannelError> {
    let reply = expect(conn, &format!("EHLO {helo}"), "EHLO", &[250]).await?;
    Ok(reply
        .lines
        .iter()
        .skip(1)
        .map(|l| l.trim().to_ascii_uppercase())
        .collect())
}

fn auth_mechanisms(ext: &[String]) -> Vec<String> {
    ext.iter()
        .filter_map(|l| {
            l.strip_prefix("AUTH ")
                .or_else(|| l.strip_prefix("AUTH="))
                .map(|m| m.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        })
        .flatten()
        .collect()
}

/// Sends one message (`data` is the RFC 5322 message with CRLF line endings).
pub(crate) async fn send_mail(
    settings: &SmtpSettings,
    from: &str,
    to: &str,
    data: &[u8],
) -> Result<(), ChannelError> {
    let mut conn = Conn::connect(
        &settings.host,
        settings.port,
        settings.security == MailSecurity::Tls,
        settings.timeout,
    )
    .await?;
    let result = transaction(&mut conn, settings, from, to, data).await;
    if result.is_ok() {
        let _ = command(&mut conn, "QUIT").await;
    }
    conn.shutdown().await;
    result
}

async fn transaction(
    conn: &mut Conn,
    settings: &SmtpSettings,
    from: &str,
    to: &str,
    data: &[u8],
) -> Result<(), ChannelError> {
    let greeting = read_reply(conn).await?;
    if greeting.code != 220 {
        return Err(reply_error("greeting", &greeting));
    }
    let mut ext = ehlo(conn, &settings.helo).await?;
    if settings.security == MailSecurity::Starttls {
        if !ext.iter().any(|e| e == "STARTTLS") {
            return Err(ChannelError::Config(
                "the SMTP server does not offer STARTTLS; refusing to send without encryption"
                    .to_owned(),
            ));
        }
        expect(conn, "STARTTLS", "STARTTLS", &[220]).await?;
        conn.start_tls().await?;
        ext = ehlo(conn, &settings.helo).await?;
    }
    let mechs = auth_mechanisms(&ext);
    if !mechs.is_empty() && !settings.password.is_empty() {
        let b64 = base64::engine::general_purpose::STANDARD;
        if mechs.iter().any(|m| m == "PLAIN") {
            let token = b64.encode(format!("\0{}\0{}", settings.username, settings.password));
            expect(conn, &format!("AUTH PLAIN {token}"), "AUTH", &[235]).await?;
        } else if mechs.iter().any(|m| m == "LOGIN") {
            expect(conn, "AUTH LOGIN", "AUTH", &[334]).await?;
            expect(conn, &b64.encode(&settings.username), "AUTH", &[334]).await?;
            expect(conn, &b64.encode(&settings.password), "AUTH", &[235]).await?;
        } else {
            return Err(ChannelError::Config(format!(
                "the SMTP server offers no supported AUTH mechanism (PLAIN / LOGIN): {}",
                mechs.join(" ")
            )));
        }
    }
    expect(conn, &format!("MAIL FROM:<{from}>"), "MAIL FROM", &[250]).await?;
    expect(conn, &format!("RCPT TO:<{to}>"), "RCPT TO", &[250, 251]).await?;
    expect(conn, "DATA", "DATA", &[354]).await?;
    conn.write_all(&dot_stuff(data)).await?;
    let reply = read_reply(conn).await?;
    if reply.code != 250 {
        return Err(reply_error("DATA", &reply));
    }
    Ok(())
}

/// Normalizes line endings to CRLF, doubles leading dots (RFC 5321 §4.5.2) and appends the
/// `.` terminator line.
pub(crate) fn dot_stuff(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 50 + 8);
    let mut at_line_start = true;
    let mut i = 0;
    while let Some(&b) = data.get(i) {
        match b {
            b'\r' => {
                out.extend_from_slice(b"\r\n");
                if data.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                at_line_start = true;
            }
            b'\n' => {
                out.extend_from_slice(b"\r\n");
                at_line_start = true;
            }
            _ => {
                if at_line_start && b == b'.' {
                    out.push(b'.');
                }
                out.push(b);
                at_line_start = false;
            }
        }
        i += 1;
    }
    if !out.is_empty() && !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    out
}

// ============================================================================
// Message building
// ============================================================================

/// Removes CR, LF and other control characters from a header value (header injection) and
/// collapses whitespace.
pub(crate) fn clean_header(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A plain `local@domain` address usable in SMTP commands and headers (ASCII, no spaces,
/// no angle brackets or other specials).
pub(crate) fn valid_address(addr: &str) -> bool {
    let Some((local, domain)) = addr.rsplit_once('@') else {
        return false;
    };
    let specials_free = addr
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"<>()[],;:\"\\".contains(&b));
    let domain_ok = domain.contains('.') || domain.eq_ignore_ascii_case("localhost");
    !local.is_empty() && !local.contains('@') && addr.len() <= 254 && domain_ok && specials_free
}

/// RFC 2047 `B` encoded words (UTF-8) for non-ASCII header text; plain ASCII stays as is.
/// Words are at most 75 characters and folded onto continuation lines.
pub(crate) fn encode_header_text(value: &str) -> String {
    let value = clean_header(value);
    let plain = value.bytes().all(|b| (0x20..0x7f).contains(&b)) && !value.contains("=?");
    if plain {
        return value;
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in value.chars() {
        if chunk.len() + c.len_utf8() > 45 {
            words.push(format!("=?UTF-8?B?{}?=", b64.encode(chunk.as_bytes())));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() {
        words.push(format!("=?UTF-8?B?{}?=", b64.encode(chunk.as_bytes())));
    }
    words.join("\r\n ")
}

/// `"Display Name" <addr>` with escaping or encoded words; just `addr` without a name.
pub(crate) fn format_mailbox(name: &str, addr: &str) -> String {
    let name = clean_header(name);
    let addr = clean_header(addr);
    if name.is_empty() {
        return addr;
    }
    if name.bytes().all(|b| (0x20..0x7f).contains(&b)) && !name.contains("=?") {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\" <{addr}>")
    } else {
        format!("{} <{addr}>", encode_header_text(&name))
    }
}

/// `<id>` references folded one per line.
fn fold_ids(ids: &[String]) -> String {
    ids.iter()
        .map(|id| format!("<{}>", clean_msg_id(id)))
        .collect::<Vec<_>>()
        .join("\r\n ")
}

/// A message id without angle brackets, whitespace or control characters.
pub(crate) fn clean_msg_id(id: &str) -> String {
    id.chars()
        .filter(|c| !c.is_control() && !c.is_whitespace() && *c != '<' && *c != '>')
        .collect()
}

/// Quoted-printable encoding (RFC 2045) of UTF-8 text with CRLF line breaks.
pub(crate) fn quoted_printable(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len() + normalized.len() / 10);
    for (n, line) in normalized.split('\n').enumerate() {
        if n > 0 {
            out.push_str("\r\n");
        }
        let bytes = line.as_bytes();
        let mut col = 0;
        for (i, &b) in bytes.iter().enumerate() {
            let last = i + 1 == bytes.len();
            let literal =
                ((b == b' ' || b == b'\t') && !last) || ((33..=126).contains(&b) && b != b'=');
            let piece = if literal {
                (b as char).to_string()
            } else {
                format!("={b:02X}")
            };
            if col + piece.len() > 75 {
                out.push_str("=\r\n");
                col = 0;
            }
            out.push_str(&piece);
            col += piece.len();
        }
    }
    out
}

/// Base64 in 76-character lines.
fn base64_lines(bytes: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 38);
    for (i, chunk) in encoded.as_bytes().chunks(76).enumerate() {
        if i > 0 {
            out.push_str("\r\n");
        }
        out.push_str(&String::from_utf8_lossy(chunk));
    }
    out
}

/// Markdown rendered to HTML; raw HTML is shown as text and images become links (no
/// remote content is loaded when the mail is opened).
pub(crate) fn markdown_to_html(markdown: &str) -> String {
    let parser = Parser::new_ext(
        markdown,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES,
    )
    .map(|event| match event {
        Event::Html(html) | Event::InlineHtml(html) => Event::Text(html),
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }),
        Event::End(TagEnd::Image) => Event::End(TagEnd::Link),
        other => other,
    });
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, parser);
    html
}

fn mime_type_or_default(mime: &str) -> String {
    let ok = mime.split_once('/').is_some_and(|(t, s)| {
        !t.is_empty()
            && !s.is_empty()
            && mime
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/+-.".contains(&b))
    });
    if ok {
        mime.to_ascii_lowercase()
    } else {
        "application/octet-stream".to_owned()
    }
}

/// `filename="..."` (ASCII) or `filename*=UTF-8''...` (RFC 2231).
fn filename_param(key: &str, name: &str) -> String {
    let name = clean_header(name).replace(['"', '\\', '/'], "_");
    let name = if name.is_empty() {
        "attachment".to_owned()
    } else {
        name
    };
    if name.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        format!("{key}=\"{name}\"")
    } else {
        let mut enc = String::new();
        for b in name.bytes() {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                enc.push(b as char);
            } else {
                let _ = write!(enc, "%{b:02X}");
            }
        }
        format!("{key}*=UTF-8''{enc}")
    }
}

/// Everything needed to build one outgoing message.
#[derive(Debug, Clone)]
pub(crate) struct Outgoing<'a> {
    pub(crate) from_name: &'a str,
    pub(crate) from_addr: &'a str,
    pub(crate) to: &'a str,
    pub(crate) subject: &'a str,
    pub(crate) message_id: &'a str,
    pub(crate) in_reply_to: Option<&'a str>,
    pub(crate) references: &'a [String],
    /// `Auto-Submitted` value (`auto-replied` for replies, `auto-generated` otherwise).
    pub(crate) auto_submitted: &'a str,
    pub(crate) date: DateTime<Utc>,
    /// Markdown text (sent as text/plain plus a rendered text/html alternative).
    pub(crate) text: &'a str,
    pub(crate) attachment: Option<&'a OutboundFile>,
}

fn boundary() -> String {
    format!("=_hespa_{}", Uuid::new_v4().simple())
}

fn push_header(out: &mut String, name: &str, value: &str) {
    out.push_str(name);
    out.push_str(": ");
    out.push_str(value);
    out.push_str("\r\n");
}

fn text_alternative(text: &str) -> String {
    let b = boundary();
    let html = format!(
        "<!DOCTYPE html>\n<html><body>\n{}</body></html>\n",
        markdown_to_html(text)
    );
    let mut out = String::new();
    push_header(
        &mut out,
        "Content-Type",
        &format!("multipart/alternative; boundary=\"{b}\""),
    );
    out.push_str("\r\n");
    let _ = write!(
        out,
        "--{b}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: quoted-printable\r\n\r\n{}\r\n",
        quoted_printable(text)
    );
    let _ = write!(
        out,
        "--{b}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Transfer-Encoding: quoted-printable\r\n\r\n{}\r\n",
        quoted_printable(&html)
    );
    let _ = write!(out, "--{b}--\r\n");
    out
}

/// Builds the RFC 5322 message (CRLF line endings, 7-bit clean).
pub(crate) fn build_message(o: &Outgoing<'_>) -> Vec<u8> {
    let mut out = String::new();
    push_header(&mut out, "From", &format_mailbox(o.from_name, o.from_addr));
    push_header(&mut out, "To", &format!("<{}>", clean_header(o.to)));
    push_header(&mut out, "Subject", &encode_header_text(o.subject));
    push_header(&mut out, "Date", &o.date.to_rfc2822());
    push_header(
        &mut out,
        "Message-ID",
        &format!("<{}>", clean_msg_id(o.message_id)),
    );
    if let Some(parent) = o.in_reply_to.map(clean_msg_id).filter(|p| !p.is_empty()) {
        push_header(&mut out, "In-Reply-To", &format!("<{parent}>"));
    }
    let refs: Vec<String> = o
        .references
        .iter()
        .map(|r| clean_msg_id(r))
        .filter(|r| !r.is_empty())
        .collect();
    if !refs.is_empty() {
        push_header(&mut out, "References", &fold_ids(&refs));
    }
    push_header(&mut out, "Auto-Submitted", &clean_header(o.auto_submitted));
    push_header(&mut out, "X-Auto-Response-Suppress", "All");
    push_header(&mut out, "MIME-Version", "1.0");
    match o.attachment {
        None => out.push_str(&text_alternative(o.text)),
        Some(file) => {
            let b = boundary();
            push_header(
                &mut out,
                "Content-Type",
                &format!("multipart/mixed; boundary=\"{b}\""),
            );
            out.push_str("\r\n");
            let _ = write!(out, "--{b}\r\n{}", text_alternative(o.text));
            let mime = mime_type_or_default(&file.mime_type);
            let _ = write!(
                out,
                "--{b}\r\nContent-Type: {mime}; {}\r\nContent-Disposition: attachment; {}\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\n{}\r\n",
                filename_param("name", &file.filename),
                filename_param("filename", &file.filename),
                base64_lines(&file.bytes)
            );
            let _ = write!(out, "--{b}--\r\n");
        }
    }
    out.into_bytes()
}
