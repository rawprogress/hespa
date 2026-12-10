//! Minimal IMAP4rev1 / IMAP4rev2 client (RFC 3501 / RFC 9051 subset): `CAPABILITY`,
//! `STARTTLS`, `LOGIN` / `AUTHENTICATE PLAIN`, `SELECT`, `UID FETCH`, `UID STORE`, `NOOP`,
//! `IDLE` (RFC 2177) and `LOGOUT`.

use std::time::Duration;

use base64::Engine as _;
use hespa_proto::MailSecurity;
use tracing::debug;

use super::net::Conn;
use crate::ChannelError;

/// Largest literal accepted from the server (a message body is capped well below this).
const MAX_LITERAL_BYTES: usize = 32 * 1024 * 1024;

/// One piece of a server response: protocol text or a literal's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    Text(String),
    Literal(Vec<u8>),
}

/// One server response (a line plus any literals it announced).
pub(crate) type Response = Vec<Piece>;

fn response_text(resp: &Response) -> String {
    resp.iter()
        .filter_map(|p| match p {
            Piece::Text(t) => Some(t.as_str()),
            Piece::Literal(_) => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    No,
    Bad,
}

/// Result of a tagged command.
#[derive(Debug)]
pub(crate) struct Tagged {
    pub(crate) untagged: Vec<Response>,
    pub(crate) status: Status,
    /// Text after the status word (e.g. `[UIDVALIDITY 3] done`).
    pub(crate) text: String,
}

impl Tagged {
    fn into_ok(self, what: &str) -> Result<Self, ChannelError> {
        match self.status {
            Status::Ok => Ok(self),
            Status::No | Status::Bad => Err(ChannelError::Email(format!(
                "IMAP {what} failed: {}",
                self.text.trim()
            ))),
        }
    }
}

/// An argument of a command: a bare atom or a string (quoted, or sent as a literal).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Arg<'a> {
    Atom(&'a str),
    Str(&'a str),
}

/// Whether `s` can be sent as an IMAP quoted string (7-bit, no CR / LF / NUL).
fn quotable(s: &str) -> bool {
    s.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// `s` as an IMAP quoted string (`"` and `\` escaped).
pub(crate) fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// What `SELECT` reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SelectInfo {
    pub(crate) uidvalidity: u32,
    pub(crate) uidnext: Option<u32>,
    pub(crate) exists: u32,
}

/// Why an `IDLE` wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdleEvent {
    /// `EXISTS` / `RECENT`: new mail may be there.
    NewMail,
    /// The wait elapsed without news.
    Timeout,
}

/// Parses `{n}` / `{n+}` at the end of a response line.
fn literal_len(line: &str) -> Option<usize> {
    let rest = line.strip_suffix('}')?;
    let open = rest.rfind('{')?;
    let digits = rest.get(open + 1..)?.trim_end_matches('+');
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The number after `key` (e.g. `UID 42`, `[UIDNEXT 7]`) in `text`, case-insensitively.
pub(crate) fn number_after(text: &str, key: &str) -> Option<u32> {
    let upper = text.to_ascii_uppercase();
    let key = key.to_ascii_uppercase();
    let mut from = 0;
    while let Some(pos) = upper.get(from..).and_then(|s| s.find(&key)) {
        let start = from + pos;
        let before_ok = start == 0
            || upper
                .as_bytes()
                .get(start - 1)
                .is_some_and(|b| !b.is_ascii_alphanumeric() && *b != b'.');
        let after = upper.get(start + key.len()..).unwrap_or_default();
        if before_ok && after.starts_with(' ') {
            let digits: String = after
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(n) = digits.parse() {
                return Some(n);
            }
        }
        from = start + key.len();
    }
    None
}

/// `* <n> <WORD>` untagged data (e.g. `* 3 EXISTS`).
fn untagged_number(text: &str, word: &str) -> Option<u32> {
    let mut parts = text.strip_prefix("* ")?.split_whitespace();
    let n = parts.next()?.parse().ok()?;
    parts
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case(word))
        .then_some(n)
}

/// One `FETCH` response: the UID, the size and the first literal (the message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    pub(crate) uid: u32,
    pub(crate) size: Option<u32>,
    pub(crate) body: Option<Vec<u8>>,
}

fn parse_fetch(resp: &Response) -> Option<Fetched> {
    let text = response_text(resp);
    let mut words = text.strip_prefix("* ")?.split_whitespace();
    let _seq: u32 = words.next()?.parse().ok()?;
    if !words.next()?.eq_ignore_ascii_case("FETCH") {
        return None;
    }
    let uid = number_after(&text, "UID")?;
    let size = number_after(&text, "RFC822.SIZE");
    let body = resp.iter().find_map(|p| match p {
        Piece::Literal(bytes) => Some(bytes.clone()),
        Piece::Text(_) => None,
    });
    Some(Fetched { uid, size, body })
}

/// An authenticated or authenticating IMAP connection.
#[derive(Debug)]
pub(crate) struct ImapClient {
    conn: Conn,
    next_tag: u32,
    caps: Vec<String>,
    /// Last `* n EXISTS` seen in a command response.
    exists: Option<u32>,
    /// `exists` changed since [`Self::take_mailbox_changed`] was last called.
    mailbox_changed: bool,
}

impl ImapClient {
    /// Connects, reads the greeting and negotiates TLS (`starttls` refuses servers without
    /// `STARTTLS`).
    pub(crate) async fn connect(
        host: &str,
        port: u16,
        security: MailSecurity,
        timeout: Duration,
    ) -> Result<Self, ChannelError> {
        let conn = Conn::connect(host, port, security == MailSecurity::Tls, timeout).await?;
        let mut client = Self {
            conn,
            next_tag: 0,
            caps: Vec::new(),
            exists: None,
            mailbox_changed: false,
        };
        let greeting = client.read_response().await?;
        let text = response_text(&greeting);
        let upper = text.to_ascii_uppercase();
        if upper.starts_with("* BYE") {
            return Err(ChannelError::Email(format!(
                "IMAP server refused the connection: {text}"
            )));
        }
        if !upper.starts_with("* OK") && !upper.starts_with("* PREAUTH") {
            return Err(ChannelError::Email("unexpected IMAP greeting".to_owned()));
        }
        client.capability().await?;
        if security == MailSecurity::Starttls {
            if !client.has_cap("STARTTLS") {
                return Err(ChannelError::Config(
                    "the IMAP server does not offer STARTTLS; refusing to continue without \
                     encryption"
                        .to_owned(),
                ));
            }
            client.command("STARTTLS").await?.into_ok("STARTTLS")?;
            client.conn.start_tls().await?;
            client.capability().await?;
        }
        Ok(client)
    }

    pub(crate) fn has_cap(&self, cap: &str) -> bool {
        self.caps.iter().any(|c| c.eq_ignore_ascii_case(cap))
    }

    fn tag(&mut self) -> String {
        self.next_tag += 1;
        format!("H{}", self.next_tag)
    }

    /// Reads one response with its literals.
    async fn read_response(&mut self) -> Result<Response, ChannelError> {
        let mut pieces = Vec::new();
        let mut line = self.conn.read_line().await?;
        loop {
            let text = String::from_utf8_lossy(&line).into_owned();
            match literal_len(&text) {
                Some(n) if n > MAX_LITERAL_BYTES => {
                    return Err(ChannelError::Email(format!(
                        "IMAP literal of {n} bytes exceeds the limit"
                    )));
                }
                Some(n) => {
                    pieces.push(Piece::Text(text));
                    pieces.push(Piece::Literal(self.conn.read_exact(n).await?));
                    line = self.conn.read_line().await?;
                }
                None => {
                    pieces.push(Piece::Text(text));
                    return Ok(pieces);
                }
            }
        }
    }

    /// Reads responses until the tagged completion of `tag`.
    async fn read_tagged(&mut self, tag: &str) -> Result<Tagged, ChannelError> {
        let mut untagged = Vec::new();
        loop {
            let resp = self.read_response().await?;
            let first = match resp.first() {
                Some(Piece::Text(t)) => t.clone(),
                _ => String::new(),
            };
            if let Some(rest) = first.strip_prefix(tag).and_then(|r| r.strip_prefix(' ')) {
                let (word, text) = rest.split_once(' ').unwrap_or((rest, ""));
                let status = match word.to_ascii_uppercase().as_str() {
                    "OK" => Status::Ok,
                    "NO" => Status::No,
                    _ => Status::Bad,
                };
                self.note_caps(text);
                return Ok(Tagged {
                    untagged,
                    status,
                    text: text.to_owned(),
                });
            }
            if first.starts_with('+') {
                return Err(ChannelError::Email(
                    "unexpected IMAP continuation request".to_owned(),
                ));
            }
            // Servers report new mail in the responses to any command, also outside IDLE.
            if let Some(n) = untagged_number(&first, "EXISTS")
                && self.exists != Some(n)
            {
                self.exists = Some(n);
                self.mailbox_changed = true;
            }
            untagged.push(resp);
        }
    }

    /// Learns capabilities from a `[CAPABILITY ...]` response code.
    fn note_caps(&mut self, text: &str) {
        let upper = text.to_ascii_uppercase();
        if let Some(start) = upper.find("[CAPABILITY ") {
            let rest = text.get(start + "[CAPABILITY ".len()..).unwrap_or_default();
            let list = rest.split(']').next().unwrap_or_default();
            self.caps = list.split_whitespace().map(str::to_owned).collect();
        }
    }

    /// Sends a command without string arguments.
    pub(crate) async fn command(&mut self, cmd: &str) -> Result<Tagged, ChannelError> {
        let tag = self.tag();
        self.conn
            .write_all(format!("{tag} {cmd}\r\n").as_bytes())
            .await?;
        self.read_tagged(&tag).await
    }

    /// Waits for a `+` continuation; `Err(Tagged)` when the command ended instead.
    async fn wait_continuation(&mut self, tag: &str) -> Result<Result<(), Tagged>, ChannelError> {
        loop {
            let resp = self.read_response().await?;
            let first = match resp.first() {
                Some(Piece::Text(t)) => t.clone(),
                _ => String::new(),
            };
            if first.starts_with('+') {
                return Ok(Ok(()));
            }
            if let Some(rest) = first.strip_prefix(tag).and_then(|r| r.strip_prefix(' ')) {
                let (word, text) = rest.split_once(' ').unwrap_or((rest, ""));
                let status = if word.eq_ignore_ascii_case("OK") {
                    Status::Ok
                } else if word.eq_ignore_ascii_case("NO") {
                    Status::No
                } else {
                    Status::Bad
                };
                return Ok(Err(Tagged {
                    untagged: Vec::new(),
                    status,
                    text: text.to_owned(),
                }));
            }
        }
    }

    /// Sends a command with arguments; strings that cannot be quoted go as literals.
    pub(crate) async fn command_args(
        &mut self,
        verb: &str,
        args: &[Arg<'_>],
    ) -> Result<Tagged, ChannelError> {
        let tag = self.tag();
        let mut line = format!("{tag} {verb}").into_bytes();
        for arg in args {
            line.push(b' ');
            match arg {
                Arg::Atom(a) => line.extend_from_slice(a.as_bytes()),
                Arg::Str(s) if quotable(s) => line.extend_from_slice(quote(s).as_bytes()),
                Arg::Str(s) => {
                    line.extend_from_slice(format!("{{{}}}\r\n", s.len()).as_bytes());
                    self.conn.write_all(&line).await?;
                    line.clear();
                    if let Err(done) = self.wait_continuation(&tag).await? {
                        return Ok(done);
                    }
                    line.extend_from_slice(s.as_bytes());
                }
            }
        }
        line.extend_from_slice(b"\r\n");
        self.conn.write_all(&line).await?;
        self.read_tagged(&tag).await
    }

    /// `CAPABILITY`.
    pub(crate) async fn capability(&mut self) -> Result<(), ChannelError> {
        let done = self.command("CAPABILITY").await?.into_ok("CAPABILITY")?;
        for resp in &done.untagged {
            let text = response_text(resp);
            let upper = text.to_ascii_uppercase();
            if upper.starts_with("* CAPABILITY ") {
                self.caps = text
                    .get("* CAPABILITY ".len()..)
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
            }
        }
        Ok(())
    }

    /// Authenticates with `AUTHENTICATE PLAIN` when offered, otherwise `LOGIN`. A rejected
    /// login is a [`ChannelError::Config`] (fatal); `[UNAVAILABLE]` stays retryable.
    pub(crate) async fn login(&mut self, user: &str, password: &str) -> Result<(), ChannelError> {
        if user.contains(['\0', '\r', '\n']) || password.contains(['\0', '\r', '\n']) {
            return Err(ChannelError::Config(
                "email username / password must not contain NUL, CR or LF".to_owned(),
            ));
        }
        let done = if self.has_cap("AUTH=PLAIN") {
            let token =
                base64::engine::general_purpose::STANDARD.encode(format!("\0{user}\0{password}"));
            if self.has_cap("SASL-IR") {
                self.command_args("AUTHENTICATE", &[Arg::Atom("PLAIN"), Arg::Atom(&token)])
                    .await?
            } else {
                let tag = self.tag();
                self.conn
                    .write_all(format!("{tag} AUTHENTICATE PLAIN\r\n").as_bytes())
                    .await?;
                match self.wait_continuation(&tag).await? {
                    Err(done) => done,
                    Ok(()) => {
                        self.conn
                            .write_all(format!("{token}\r\n").as_bytes())
                            .await?;
                        self.read_tagged(&tag).await?
                    }
                }
            }
        } else if self.has_cap("LOGINDISABLED") {
            return Err(ChannelError::Config(
                "the IMAP server disables LOGIN and offers no AUTH=PLAIN".to_owned(),
            ));
        } else {
            self.command_args("LOGIN", &[Arg::Str(user), Arg::Str(password)])
                .await?
        };
        match done.status {
            Status::Ok => {
                // Capabilities may change after authentication.
                if !done.text.to_ascii_uppercase().contains("[CAPABILITY ") {
                    self.capability().await?;
                }
                Ok(())
            }
            Status::No | Status::Bad => {
                let reason = done.text.trim().to_owned();
                if reason.to_ascii_uppercase().contains("[UNAVAILABLE]") {
                    Err(ChannelError::Email(format!(
                        "IMAP login temporarily unavailable: {reason}"
                    )))
                } else {
                    Err(ChannelError::Config(format!(
                        "IMAP login rejected: {reason}"
                    )))
                }
            }
        }
    }

    /// `SELECT <mailbox>`; a refused mailbox is a [`ChannelError::Config`].
    pub(crate) async fn select(&mut self, mailbox: &str) -> Result<SelectInfo, ChannelError> {
        let done = self.command_args("SELECT", &[Arg::Str(mailbox)]).await?;
        if done.status != Status::Ok {
            return Err(ChannelError::Config(format!(
                "IMAP SELECT {mailbox:?} failed: {}",
                done.text.trim()
            )));
        }
        let mut info = SelectInfo::default();
        let mut found_validity = false;
        for resp in &done.untagged {
            let text = response_text(resp);
            if let Some(v) = number_after(&text, "[UIDVALIDITY") {
                info.uidvalidity = v;
                found_validity = true;
            }
            if let Some(v) = number_after(&text, "[UIDNEXT") {
                info.uidnext = Some(v);
            }
            if let Some(n) = untagged_number(&text, "EXISTS") {
                info.exists = n;
            }
        }
        if !found_validity {
            return Err(ChannelError::Email(
                "IMAP server did not report UIDVALIDITY".to_owned(),
            ));
        }
        Ok(info)
    }

    /// The highest UID in the mailbox (`FETCH * (UID)`), `0` when empty.
    pub(crate) async fn highest_uid(&mut self, exists: u32) -> Result<u32, ChannelError> {
        if exists == 0 {
            return Ok(0);
        }
        let done = self.command("FETCH * (UID)").await?.into_ok("FETCH")?;
        Ok(done
            .untagged
            .iter()
            .filter_map(parse_fetch)
            .map(|f| f.uid)
            .max()
            .unwrap_or(0))
    }

    /// UIDs and sizes of messages with UID ≥ `from_uid` (sorted, de-duplicated).
    pub(crate) async fn uids_since(&mut self, from_uid: u32) -> Result<Vec<Fetched>, ChannelError> {
        let done = self
            .command(&format!("UID FETCH {from_uid}:* (UID RFC822.SIZE)"))
            .await?
            .into_ok("UID FETCH")?;
        let mut out: Vec<Fetched> = done
            .untagged
            .iter()
            .filter_map(parse_fetch)
            .filter(|f| f.uid >= from_uid)
            .collect();
        out.sort_by_key(|f| f.uid);
        out.dedup_by_key(|f| f.uid);
        Ok(out)
    }

    /// The full message `uid` without setting `\Seen` (`BODY.PEEK[]`); `None` when gone.
    pub(crate) async fn fetch_message(
        &mut self,
        uid: u32,
    ) -> Result<Option<Fetched>, ChannelError> {
        let done = self
            .command(&format!("UID FETCH {uid} (UID RFC822.SIZE BODY.PEEK[])"))
            .await?
            .into_ok("UID FETCH")?;
        Ok(done
            .untagged
            .iter()
            .filter_map(parse_fetch)
            .find(|f| f.uid == uid && f.body.is_some()))
    }

    /// Marks `uid` as read.
    pub(crate) async fn mark_seen(&mut self, uid: u32) -> Result<(), ChannelError> {
        self.command(&format!("UID STORE {uid} +FLAGS.SILENT (\\Seen)"))
            .await?
            .into_ok("UID STORE")?;
        Ok(())
    }

    /// `NOOP` (lets the server report new mail); `true` when it reported `EXISTS`.
    pub(crate) async fn noop(&mut self) -> Result<bool, ChannelError> {
        let done = self.command("NOOP").await?.into_ok("NOOP")?;
        Ok(done.untagged.iter().any(|r| {
            let t = response_text(r);
            untagged_number(&t, "EXISTS").is_some() || untagged_number(&t, "RECENT").is_some()
        }))
    }

    /// Starts `IDLE`; returns the tag to finish it with [`Self::idle_done`] and whether the
    /// server already reported new mail before accepting the command.
    pub(crate) async fn idle_start(&mut self) -> Result<(String, bool), ChannelError> {
        let tag = self.tag();
        self.conn
            .write_all(format!("{tag} IDLE\r\n").as_bytes())
            .await?;
        let mut new_mail = false;
        loop {
            let resp = self.read_response().await?;
            let text = response_text(&resp);
            if text.starts_with('+') {
                return Ok((tag, new_mail));
            }
            if let Some(rest) = text
                .strip_prefix(tag.as_str())
                .and_then(|r| r.strip_prefix(' '))
            {
                return Err(ChannelError::Email(format!(
                    "IMAP IDLE refused: {}",
                    rest.trim()
                )));
            }
            if untagged_number(&text, "EXISTS").is_some()
                || untagged_number(&text, "RECENT").is_some()
            {
                new_mail = true;
            }
        }
    }

    /// Waits up to `wait` for new mail while idling. `* BYE` is an error (reconnect).
    pub(crate) async fn idle_wait(&mut self, wait: Duration) -> Result<IdleEvent, ChannelError> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return Ok(IdleEvent::Timeout);
            }
            let Some(line) = self.conn.read_line_within(left).await? else {
                return Ok(IdleEvent::Timeout);
            };
            let text = String::from_utf8_lossy(&line);
            if text.to_ascii_uppercase().starts_with("* BYE") {
                return Err(ChannelError::Email(format!(
                    "IMAP server closed the session: {text}"
                )));
            }
            if untagged_number(&text, "EXISTS").is_some()
                || untagged_number(&text, "RECENT").is_some()
            {
                return Ok(IdleEvent::NewMail);
            }
            debug!(response = %text, "ignoring IMAP response during IDLE");
        }
    }

    /// Whether a command response announced a different message count since the last call.
    /// Mail that arrives between a check and the next `IDLE` is only announced this way:
    /// the server does not repeat it once `IDLE` starts.
    pub(crate) fn take_mailbox_changed(&mut self) -> bool {
        std::mem::take(&mut self.mailbox_changed)
    }

    /// Ends `IDLE` with `DONE`.
    pub(crate) async fn idle_done(&mut self, tag: &str) -> Result<(), ChannelError> {
        self.conn.write_all(b"DONE\r\n").await?;
        self.read_tagged(tag).await?.into_ok("IDLE")?;
        Ok(())
    }

    /// `LOGOUT` (best effort) and close.
    pub(crate) async fn logout(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(3), self.command("LOGOUT")).await;
        self.conn.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_literals_numbers_and_quotes() {
        assert_eq!(literal_len("* 1 FETCH (BODY[] {42}"), Some(42));
        assert_eq!(literal_len("* 1 FETCH (BODY[] {42+}"), Some(42));
        assert_eq!(literal_len("* OK {x}"), None);
        assert_eq!(literal_len("* OK done"), None);
        assert_eq!(
            number_after("* OK [UIDVALIDITY 77] ok", "[UIDVALIDITY"),
            Some(77)
        );
        assert_eq!(
            number_after("* 3 FETCH (RFC822.SIZE 10 UID 9)", "UID"),
            Some(9)
        );
        assert_eq!(
            number_after("* 3 FETCH (UID 9 RFC822.SIZE 10)", "RFC822.SIZE"),
            Some(10)
        );
        assert_eq!(untagged_number("* 4 EXISTS", "EXISTS"), Some(4));
        assert_eq!(untagged_number("* 4 RECENT", "EXISTS"), None);
        assert_eq!(quote(r#"pa"ss\word"#), r#""pa\"ss\\word""#);
        assert!(quotable("plain ascii"));
        assert!(!quotable("pässword"));
    }

    #[test]
    fn fetch_responses_carry_uid_size_and_body() {
        let resp = vec![
            Piece::Text("* 2 FETCH (UID 17 RFC822.SIZE 5 BODY[] {5}".to_owned()),
            Piece::Literal(b"hello".to_vec()),
            Piece::Text(")".to_owned()),
        ];
        assert_eq!(
            parse_fetch(&resp),
            Some(Fetched {
                uid: 17,
                size: Some(5),
                body: Some(b"hello".to_vec())
            })
        );
        assert_eq!(
            parse_fetch(&vec![Piece::Text("* 2 EXISTS".to_owned())]),
            None
        );
    }
}
