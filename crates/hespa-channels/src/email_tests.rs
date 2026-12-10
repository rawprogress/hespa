//! Email bridge tests against a scripted mock IMAP server, a mock SMTP server (both plain
//! TCP on 127.0.0.1 with security `none`) and the chat core's fake daemon.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use hespa_proto::{ChannelKind, ChannelState, ClientFrame, EmailConfig, MailSecurity, ServerFrame};
use mail_parser::MessageParser;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};

use super::*;
use crate::chat_core::testkit::{FakeDaemon, WAIT, assistant_text, turn_complete};
use crate::common::route_fixtures;

const ME: &str = "hespa@example.org";
const ALICE: &str = "alice@example.org";
const PASSWORD: &str = "app pass \"word\"";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn config(imap_port: u16, smtp_port: u16) -> EmailConfig {
    EmailConfig {
        imap_host: "127.0.0.1".to_owned(),
        imap_port,
        imap_security: MailSecurity::None,
        smtp_host: "127.0.0.1".to_owned(),
        smtp_port,
        smtp_security: MailSecurity::None,
        username: ME.to_owned(),
        password_env: "HESPA_TEST_EMAIL_PASSWORD".to_owned(),
        from_address: None,
        from_name: "Hespa Bot".to_owned(),
        mailbox: "INBOX".to_owned(),
        allowed_senders: vec![ALICE.to_owned(), "@team.example".to_owned()],
        default_bot: "assistant".to_owned(),
        push_postfach: true,
        poll_interval_secs: 1,
        trusted_authserv_id: Some("mx.test".to_owned()),
        require_authentication: false,
        trust_tools: false,
    }
}

/// A raw mail with the given extra header lines (CRLF-terminated) and body.
fn mail(from: &str, subject: &str, id: &str, extra: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\n{extra}\
         Date: Thu, 10 Dec 2026 09:00:00 +0000\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

fn accept(raw: &[u8], cfg: &EmailConfig) -> ParsedMail {
    match evaluate(raw, cfg) {
        Verdict::Accept(mail) => *mail,
        other => panic!("expected the mail to be accepted, got {other:?}"),
    }
}

// ============================================================================
// Mock IMAP server
// ============================================================================

#[derive(Debug)]
struct ImapModel {
    uidvalidity: u32,
    next_uid: u32,
    messages: Vec<(u32, Vec<u8>)>,
    idle: bool,
    starttls: bool,
    password: String,
    commands: Vec<String>,
    seen: Vec<u32>,
    reported: usize,
    /// Delivered (without an IDLE push) while the bridge marks the next mail read, like mail
    /// arriving between a check and the next IDLE; announced in the STORE response.
    arrive_on_store: Option<Vec<u8>>,
}

impl ImapModel {
    fn new(idle: bool) -> Self {
        Self {
            uidvalidity: 7,
            next_uid: 1,
            messages: Vec::new(),
            idle,
            starttls: false,
            password: PASSWORD.to_owned(),
            commands: Vec::new(),
            seen: Vec::new(),
            reported: 0,
            arrive_on_store: None,
        }
    }
}

struct MockImap {
    port: u16,
    model: Arc<Mutex<ImapModel>>,
    notify: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockImap {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockImap {
    async fn start(model: ImapModel) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let model = Arc::new(Mutex::new(model));
        let notify = Arc::new(Notify::new());
        let (m, n) = (Arc::clone(&model), Arc::clone(&notify));
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve_imap(stream, Arc::clone(&m), Arc::clone(&n)));
            }
        });
        Self {
            port,
            model,
            notify,
            task,
        }
    }

    fn add(&self, raw: Vec<u8>) -> u32 {
        let uid = {
            let mut m = lock(&self.model);
            let uid = m.next_uid;
            m.next_uid += 1;
            m.messages.push((uid, raw));
            uid
        };
        self.notify.notify_one();
        uid
    }

    async fn wait_for(&self, what: &str, cond: impl Fn(&ImapModel) -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while tokio::time::Instant::now() < deadline {
            if cond(&lock(&self.model)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("mock IMAP: timed out waiting for {what}");
    }

    fn commands(&self) -> Vec<String> {
        lock(&self.model).commands.clone()
    }
}

fn fetch_line(seq: usize, uid: u32, raw: &[u8], with_body: bool) -> Vec<u8> {
    let mut out = format!("* {seq} FETCH (UID {uid} RFC822.SIZE {}", raw.len()).into_bytes();
    if with_body {
        out.extend_from_slice(format!(" BODY[] {{{}}}\r\n", raw.len()).as_bytes());
        out.extend_from_slice(raw);
    }
    out.extend_from_slice(b")\r\n");
    out
}

fn parse_uid_set(set: &str, max: u32) -> (u32, u32) {
    match set.split_once(':') {
        Some((a, "*")) => {
            let a: u32 = a.parse().unwrap();
            (a.min(max), a.max(max))
        }
        Some((a, b)) => (a.parse().unwrap(), b.parse().unwrap()),
        None => {
            let a: u32 = set.parse().unwrap();
            (a, a)
        }
    }
}

async fn serve_imap(stream: TcpStream, model: Arc<Mutex<ImapModel>>, notify: Arc<Notify>) {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let _ = w.write_all(b"* OK mock IMAP ready\r\n").await;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end().to_owned();
        let Some((tag, rest)) = line.split_once(' ') else {
            continue;
        };
        let upper = rest.to_ascii_uppercase();
        lock(&model).commands.push(rest.to_owned());
        let mut out: Vec<u8> = Vec::new();
        if upper == "CAPABILITY" {
            let m = lock(&model);
            let mut caps = "* CAPABILITY IMAP4rev1".to_owned();
            if m.idle {
                caps.push_str(" IDLE");
            }
            if m.starttls {
                caps.push_str(" STARTTLS");
            }
            out.extend_from_slice(format!("{caps}\r\n{tag} OK done\r\n").as_bytes());
        } else if upper.starts_with("LOGIN ") {
            let expected = format!(
                "LOGIN {} {}",
                imap::quote(ME),
                imap::quote(&lock(&model).password)
            );
            let status = if rest == expected { "OK" } else { "NO" };
            out.extend_from_slice(
                format!("{tag} {status} [AUTHENTICATIONFAILED] login\r\n").as_bytes(),
            );
        } else if upper.starts_with("SELECT ") {
            let mut m = lock(&model);
            m.reported = m.messages.len();
            out.extend_from_slice(
                format!(
                    "* {} EXISTS\r\n* OK [UIDVALIDITY {}] ok\r\n* OK [UIDNEXT {}] ok\r\n\
                     {tag} OK [READ-WRITE] SELECT completed\r\n",
                    m.messages.len(),
                    m.uidvalidity,
                    m.next_uid
                )
                .as_bytes(),
            );
        } else if let Some(args) = upper.strip_prefix("UID FETCH ") {
            let m = lock(&model);
            let max = m.messages.last().map_or(0, |(u, _)| *u);
            let (set, items) = args.split_once(' ').unwrap();
            let (lo, hi) = parse_uid_set(set, max);
            let with_body = items.contains("BODY.PEEK[]");
            for (i, (uid, raw)) in m.messages.iter().enumerate() {
                if *uid >= lo && *uid <= hi {
                    out.extend_from_slice(&fetch_line(i + 1, *uid, raw, with_body));
                }
            }
            out.extend_from_slice(format!("{tag} OK UID FETCH completed\r\n").as_bytes());
        } else if upper == "FETCH * (UID)" {
            let m = lock(&model);
            if let Some((uid, raw)) = m.messages.last() {
                out.extend_from_slice(&fetch_line(m.messages.len(), *uid, raw, false));
            }
            out.extend_from_slice(format!("{tag} OK FETCH completed\r\n").as_bytes());
        } else if let Some(args) = upper.strip_prefix("UID STORE ") {
            let uid: u32 = args.split_whitespace().next().unwrap().parse().unwrap();
            assert!(args.contains("+FLAGS") && args.contains("\\SEEN"), "{args}");
            let mut m = lock(&model);
            m.seen.push(uid);
            if let Some(raw) = m.arrive_on_store.take() {
                let uid = m.next_uid;
                m.next_uid += 1;
                m.messages.push((uid, raw));
            }
            if m.messages.len() != m.reported {
                m.reported = m.messages.len();
                out.extend_from_slice(format!("* {} EXISTS\r\n", m.messages.len()).as_bytes());
            }
            out.extend_from_slice(format!("{tag} OK STORE completed\r\n").as_bytes());
        } else if upper == "NOOP" {
            let mut m = lock(&model);
            if m.messages.len() != m.reported {
                m.reported = m.messages.len();
                out.extend_from_slice(format!("* {} EXISTS\r\n", m.messages.len()).as_bytes());
            }
            out.extend_from_slice(format!("{tag} OK NOOP completed\r\n").as_bytes());
        } else if upper == "IDLE" {
            if w.write_all(b"+ idling\r\n").await.is_err() {
                return;
            }
            loop {
                let mut done = String::new();
                tokio::select! {
                    n = r.read_line(&mut done) => {
                        if n.unwrap_or(0) == 0 {
                            return;
                        }
                        lock(&model).commands.push(done.trim_end().to_owned());
                        break;
                    }
                    () = notify.notified() => {
                        let exists = {
                            let mut m = lock(&model);
                            m.reported = m.messages.len();
                            m.messages.len()
                        };
                        let _ = w.write_all(format!("* {exists} EXISTS\r\n").as_bytes()).await;
                    }
                }
            }
            out.extend_from_slice(format!("{tag} OK IDLE terminated\r\n").as_bytes());
        } else if upper == "LOGOUT" {
            let _ = w
                .write_all(format!("* BYE bye\r\n{tag} OK LOGOUT\r\n").as_bytes())
                .await;
            return;
        } else {
            out.extend_from_slice(format!("{tag} BAD unsupported\r\n").as_bytes());
        }
        if w.write_all(&out).await.is_err() {
            return;
        }
    }
}

// ============================================================================
// Mock SMTP server
// ============================================================================

#[derive(Debug, Clone)]
struct SmtpMail {
    from: String,
    to: String,
    /// DATA payload as transmitted (dot-stuffed, CRLF), without the terminator.
    raw: String,
}

impl SmtpMail {
    /// The message with dot-stuffing removed.
    fn message(&self) -> String {
        self.raw
            .split("\r\n")
            .map(|l| l.strip_prefix('.').unwrap_or(l))
            .collect::<Vec<_>>()
            .join("\r\n")
    }
}

#[derive(Debug, Default)]
struct SmtpModel {
    starttls: bool,
    auth_login_only: bool,
    rcpt_reply: Option<String>,
    auth: Vec<String>,
    mails: Vec<SmtpMail>,
}

struct MockSmtp {
    port: u16,
    model: Arc<Mutex<SmtpModel>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockSmtp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockSmtp {
    async fn start(model: SmtpModel) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let model = Arc::new(Mutex::new(model));
        let m = Arc::clone(&model);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve_smtp(stream, Arc::clone(&m)));
            }
        });
        Self { port, model, task }
    }

    async fn wait_mails(&self, n: usize) -> Vec<SmtpMail> {
        let deadline = tokio::time::Instant::now() + WAIT;
        while tokio::time::Instant::now() < deadline {
            let mails = lock(&self.model).mails.clone();
            if mails.len() >= n {
                return mails;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("mock SMTP: timed out waiting for {n} mails");
    }
}

async fn serve_smtp(stream: TcpStream, model: Arc<Mutex<SmtpModel>>) {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let _ = w.write_all(b"220 mock ESMTP\r\n").await;
    let (mut from, mut to) = (String::new(), String::new());
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end().to_owned();
        let upper = line.to_ascii_uppercase();
        let reply = if upper.starts_with("EHLO ") {
            let m = lock(&model);
            let mut ext = "250-mock\r\n".to_owned();
            if m.starttls {
                ext.push_str("250-STARTTLS\r\n");
            }
            if m.auth_login_only {
                ext.push_str("250-AUTH LOGIN\r\n");
            } else {
                ext.push_str("250-AUTH PLAIN LOGIN\r\n");
            }
            ext.push_str("250 8BITMIME\r\n");
            ext
        } else if let Some(token) = line.strip_prefix("AUTH PLAIN ") {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(token)
                .unwrap();
            lock(&model)
                .auth
                .push(String::from_utf8_lossy(&decoded).into_owned());
            "235 ok\r\n".to_owned()
        } else if upper == "AUTH LOGIN" {
            let _ = w.write_all(b"334 VXNlcm5hbWU6\r\n").await;
            let mut user = String::new();
            let _ = r.read_line(&mut user).await;
            let _ = w.write_all(b"334 UGFzc3dvcmQ6\r\n").await;
            let mut pass = String::new();
            let _ = r.read_line(&mut pass).await;
            let b64 = base64::engine::general_purpose::STANDARD;
            let user = b64.decode(user.trim()).unwrap();
            let pass = b64.decode(pass.trim()).unwrap();
            lock(&model).auth.push(format!(
                "LOGIN {} {}",
                String::from_utf8_lossy(&user),
                String::from_utf8_lossy(&pass)
            ));
            "235 ok\r\n".to_owned()
        } else if let Some(addr) = line.strip_prefix("MAIL FROM:") {
            from = addr.trim_matches(['<', '>']).to_owned();
            "250 ok\r\n".to_owned()
        } else if let Some(addr) = line.strip_prefix("RCPT TO:") {
            to = addr.trim_matches(['<', '>']).to_owned();
            lock(&model)
                .rcpt_reply
                .clone()
                .unwrap_or_else(|| "250 ok\r\n".to_owned())
        } else if upper == "DATA" {
            let _ = w.write_all(b"354 go ahead\r\n").await;
            let mut lines = Vec::new();
            loop {
                let mut l = String::new();
                if r.read_line(&mut l).await.unwrap_or(0) == 0 {
                    return;
                }
                assert!(l.ends_with("\r\n"), "DATA lines must end with CRLF: {l:?}");
                let l = l.trim_end_matches("\r\n").to_owned();
                if l == "." {
                    break;
                }
                lines.push(l);
            }
            lock(&model).mails.push(SmtpMail {
                from: from.clone(),
                to: to.clone(),
                raw: lines.join("\r\n"),
            });
            "250 queued\r\n".to_owned()
        } else if upper == "QUIT" {
            let _ = w.write_all(b"221 bye\r\n").await;
            return;
        } else {
            "500 unknown\r\n".to_owned()
        };
        if w.write_all(reply.as_bytes()).await.is_err() {
            return;
        }
    }
}

fn smtp_settings(port: u16) -> SmtpSettings {
    SmtpSettings {
        host: "127.0.0.1".to_owned(),
        port,
        security: MailSecurity::None,
        username: ME.to_owned(),
        password: PASSWORD.to_owned(),
        helo: "example.org".to_owned(),
        timeout: Duration::from_secs(5),
    }
}

// ============================================================================
// Pure helpers
// ============================================================================

#[test]
fn watermark_starts_at_the_newest_mail_and_persists() {
    let tmp = TempDir::new().unwrap();
    let path = state_path(tmp.path());
    assert_eq!(load_watermark(&path), None);

    // First start: existing mail (UID 1..=41) is skipped.
    let (wm, changed) = resolve_watermark(load_watermark(&path), "INBOX", 9, 41);
    assert!(changed);
    assert_eq!(wm.last_uid, 41);
    save_watermark(&path, &wm);

    // Restart with the same UIDVALIDITY: the saved position wins.
    let mut wm = load_watermark(&path).unwrap();
    wm.last_uid = 44;
    save_watermark(&path, &wm);
    let (again, changed) = resolve_watermark(load_watermark(&path), "INBOX", 9, 50);
    assert!(!changed);
    assert_eq!(again.last_uid, 44);

    // A new UIDVALIDITY or another mailbox resets to the newest mail.
    let (reset, changed) = resolve_watermark(load_watermark(&path), "INBOX", 10, 3);
    assert!(changed);
    assert_eq!((reset.uidvalidity, reset.last_uid), (10, 3));
    let (other, changed) = resolve_watermark(load_watermark(&path), "Hespa", 9, 5);
    assert!(changed);
    assert_eq!((other.mailbox.as_str(), other.last_uid), ("Hespa", 5));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn loop_protection_ignores_automated_own_and_list_mail() {
    let cfg = config(1, 1);
    let cases: &[(&str, &str, &str)] = &[
        (ALICE, "Auto-Submitted: auto-replied\r\n", "Auto-Submitted"),
        (
            ALICE,
            "Auto-Submitted: auto-generated\r\n",
            "Auto-Submitted",
        ),
        (ALICE, "Precedence: bulk\r\n", "Precedence"),
        (ALICE, "Precedence: list\r\n", "Precedence"),
        (ALICE, "Precedence: junk\r\n", "Precedence"),
        (
            ALICE,
            "List-Id: <dev.lists.example.org>\r\n",
            "mailing list",
        ),
        (
            ALICE,
            "List-Unsubscribe: <mailto:leave@example.org>\r\n",
            "mailing list",
        ),
        (ALICE, "Return-Path: <>\r\n", "bounce"),
        ("MAILER-DAEMON@example.org", "", "bounce"),
        ("postmaster@team.example", "", "bounce"),
        (ME, "", "own message"),
        ("Hespa <HESPA@example.org>", "", "own message"),
    ];
    for (from, extra, reason) in cases {
        let raw = mail(from, "Hi", "x@example.org", extra, "hello");
        assert_eq!(
            evaluate(&raw, &cfg),
            Verdict::Ignore(reason),
            "from {from} with {extra:?}"
        );
    }
    // `Auto-Submitted: no` and normal precedence are a person's mail.
    let raw = mail(
        ALICE,
        "Hi",
        "x@example.org",
        "Auto-Submitted: no\r\nPrecedence: normal\r\n",
        "hello",
    );
    assert_eq!(accept(&raw, &cfg).from, ALICE);
}

#[test]
fn allowlist_matches_addresses_and_domains() {
    let cfg = config(1, 1);
    for ok in [
        "alice@example.org",
        "Alice@Example.ORG",
        "bob@team.example",
        "\"Bob B\" <BOB@TEAM.EXAMPLE>",
    ] {
        let raw = mail(ok, "Hi", "a@x.example", "", "hello");
        assert!(matches!(evaluate(&raw, &cfg), Verdict::Accept(_)), "{ok}");
    }
    for bad in [
        "mallory@example.org",
        "eve@evilteam.example",
        "bob@sub.team.example",
    ] {
        let raw = mail(bad, "Hi", "a@x.example", "", "hello");
        assert_eq!(
            evaluate(&raw, &cfg),
            Verdict::NotAllowed(bad.to_owned()),
            "{bad}"
        );
    }

    let transport = EmailTransport::new(&cfg, PASSWORD);
    let list = vec!["alice@example.org".to_owned(), "@team.example".to_owned()];
    assert!(transport.chat_allowed("alice@example.org", &list));
    assert!(transport.chat_allowed("carol@team.example", &list));
    assert!(!transport.chat_allowed("carol@example.org", &list));
    assert!(!transport.chat_allowed("", &list));
    assert!(!transport.is_direct_chat("alice@example.org"));
    let caps = transport.caps();
    assert!(!caps.pairing && !caps.remote_control && caps.reply_per_turn);
    assert!(caps.chunk_limit >= 50_000);
}

fn ar(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

#[test]
fn authentication_requires_a_pass_from_the_trusted_server() {
    let id = "mx.test";
    let fail = |h: &[&str]| authentication_failure(&ar(h), id, "example.org");
    // DMARC pass, or a DKIM pass aligned with the From domain (same or parent domain).
    assert_eq!(
        fail(&["mx.test; spf=pass; dkim=none; dmarc=pass header.from=example.org"]),
        None
    );
    assert_eq!(
        fail(&["MX.Test 1; dkim=pass (2048-bit key) header.d=example.org header.s=s1"]),
        None
    );
    assert_eq!(
        authentication_failure(
            &ar(&["mx.test; dkim=pass header.d=example.org"]),
            id,
            "mail.example.org"
        ),
        None
    );
    assert_eq!(fail(&["mx.test; dkim=pass header.i=@example.org"]), None);
    // Nothing that authenticates the From domain.
    for h in [
        "mx.test; spf=softfail; dkim=none; dmarc=none",
        "mx.test; spf=pass smtp.mailfrom=example.org",
        "mx.test; none",
        "mx.test; dkim=pass header.d=attacker.example",
        "mx.test; dkim=pass header.d=sub.example.org",
        "mx.test; dkim=pass header.d=org",
        "mx.test; dkim=pass header.d=badexample.org",
        "mx.test; dmarc=pass header.from=attacker.example",
    ] {
        assert!(fail(&[h]).is_some(), "{h}");
    }
    // Headers from other ids are ignored, whatever they claim; fail closed without ours.
    assert_eq!(
        fail(&["evil.example; dmarc=pass header.from=example.org"]),
        Some("no Authentication-Results from `mx.test`".to_owned())
    );
    assert!(fail(&[]).is_some());
    // Every header of the trusted server counts, wherever it sits, and dmarc=fail wins.
    assert_eq!(
        fail(&[
            "mx.test; spf=pass; dkim=pass header.d=example.org",
            "mx.test; dmarc=fail header.from=example.org",
        ]),
        Some("dmarc=fail".to_owned())
    );
    assert_eq!(
        fail(&[
            "evil.example; dmarc=fail",
            "mx.test; spf=none",
            "mx.test; dmarc=pass (p=reject) header.from=example.org",
        ]),
        None
    );
    // The authserv-id is not a result.
    assert!(fail(&["dmarc=pass.example; spf=pass"]).is_some());
}

#[test]
fn evaluate_authenticates_the_single_from_sender() {
    let mut cfg = config(1, 1);
    cfg.require_authentication = true;
    let pass = "Authentication-Results: mx.test; dkim=pass header.d=example.org; dmarc=pass\r\n";
    let ok = mail(ALICE, "Hi", "a@x.example", pass, "hello");
    assert!(matches!(evaluate(&ok, &cfg), Verdict::Accept(_)));

    // A server further down the path, or the sender, wrote this one.
    let foreign = mail(
        ALICE,
        "Hi",
        "b@x.example",
        "Authentication-Results: mx.example.org; dmarc=pass header.from=example.org\r\n",
        "hello",
    );
    assert!(matches!(evaluate(&foreign, &cfg), Verdict::Spoofed(..)));
    let missing = mail(ALICE, "Hi", "c@x.example", "", "hello");
    assert!(matches!(evaluate(&missing, &cfg), Verdict::Spoofed(..)));

    // Two From headers: verifiers and the bridge could judge different senders.
    let double = format!(
        "From: mallory@attacker.example\r\n{}",
        String::from_utf8_lossy(&mail(ALICE, "Hi", "d@x.example", pass, "hello"))
    );
    assert!(matches!(
        evaluate(double.as_bytes(), &cfg),
        Verdict::Spoofed(..)
    ));
    let two_addresses = mail(
        &format!("{ALICE}, mallory@attacker.example"),
        "Hi",
        "e@x.example",
        pass,
        "hello",
    );
    assert!(matches!(
        evaluate(&two_addresses, &cfg),
        Verdict::Spoofed(..)
    ));
    // Even with authentication off, one sender only.
    cfg.require_authentication = false;
    assert!(matches!(
        evaluate(double.as_bytes(), &cfg),
        Verdict::Spoofed(..)
    ));
    assert!(matches!(evaluate(&missing, &cfg), Verdict::Accept(_)));

    // No trusted server configured: fail closed, and the bridge refuses to start.
    cfg.require_authentication = true;
    cfg.trusted_authserv_id = Some("  ".to_owned());
    assert!(matches!(evaluate(&ok, &cfg), Verdict::Spoofed(..)));
    assert!(matches!(
        validate(&cfg, PASSWORD),
        Err(ChannelError::Config(_))
    ));
    cfg.trusted_authserv_id = None;
    cfg.require_authentication = false;
    assert!(validate(&cfg, PASSWORD).is_ok());
}

#[test]
fn quoted_history_is_stripped_with_a_note() {
    let body = "Sounds good, please deploy.\n\nOn Wed, Dec 9, 2026 at 10:00 AM Hespa <hespa@example.org> wrote:\n> Build is green.\n> Deploy?\n";
    let (text, stripped) = strip_quoted(body);
    assert_eq!(text, "Sounds good, please deploy.");
    assert!(stripped);

    let wrapped =
        "Yes.\n\nOn Wed, Dec 9, 2026 at 10:00 AM Hespa Bot <hespa@example.org>\nwrote:\n> old";
    assert_eq!(strip_quoted(wrapped), ("Yes.".to_owned(), true));

    let german = "Passt.\n\nAm 09.12.2026 um 10:00 schrieb Hespa <hespa@example.org>:\n> alt";
    assert_eq!(strip_quoted(german).0, "Passt.");

    let outlook = "Thanks!\n\n-----Original Message-----\nFrom: Hespa\nSent: today";
    assert_eq!(strip_quoted(outlook), ("Thanks!".to_owned(), true));

    let inline = "> question one\nanswer one\n> question two\nanswer two";
    assert_eq!(
        strip_quoted(inline),
        ("answer one\nanswer two".to_owned(), true)
    );

    let plain = "Just a note.\nOn second thought, nothing else.";
    assert_eq!(strip_quoted(plain), (plain.to_owned(), false));

    let cfg = config(1, 1);
    let raw = mail(ALICE, "Re: Deploy", "q@x.example", "", body);
    let parsed = accept(&raw, &cfg);
    let text = compose_text(&parsed);
    assert!(text.contains("Sounds good, please deploy."));
    assert!(!text.contains("Build is green"));
    assert!(text.ends_with("[Quoted reply history removed.]"), "{text}");
}

#[test]
fn conversation_keys_and_reply_chains_follow_the_thread_root() {
    let refs = vec!["root@x".to_owned(), "mid@x".to_owned()];
    assert_eq!(conversation_root(&refs, Some("mid@x"), "own@x"), "root@x");
    assert_eq!(
        conversation_root(&[], Some("<parent@x>"), "own@x"),
        "parent@x"
    );
    assert_eq!(conversation_root(&[], None, "<own@x>"), "own@x");
    // Same mail thread, different senders: separate Hespa threads.
    assert_eq!(
        conversation_key("root@x", "Alice@Example.org"),
        "alice@example.org root@x"
    );
    assert_ne!(
        conversation_key("root@x", "alice@example.org"),
        conversation_key("root@x", "bob@example.org")
    );

    assert_eq!(
        reply_chain(&refs, Some("mid@x"), "own@x"),
        vec!["root@x", "mid@x", "own@x"]
    );
    assert_eq!(
        reply_chain(&[], Some("parent@x"), "own@x"),
        vec!["parent@x", "own@x"]
    );
    assert_eq!(reply_chain(&[], None, "own@x"), vec!["own@x"]);
    // Long chains keep the root and the newest ids.
    let long: Vec<String> = (0..40).map(|i| format!("m{i}@x")).collect();
    let chain = reply_chain(&long, None, "own@x");
    assert_eq!(chain.len(), MAX_REFERENCES);
    assert_eq!(chain.first().map(String::as_str), Some("m0@x"));
    assert_eq!(chain.last().map(String::as_str), Some("own@x"));
    assert_eq!(chain.get(1).map(String::as_str), Some("m22@x"));

    let cfg = config(1, 1);
    let raw = mail(
        "Alice Example <alice@example.org>",
        "AW: Re: Fwd: Quarterly report",
        "m3@mail.example",
        "In-Reply-To: <m2@hespa.example>\r\nReferences: <m1@mail.example> <m2@hespa.example>\r\n",
        "Looks fine.",
    );
    let parsed = accept(&raw, &cfg);
    let store = MediaStore::default();
    let inbound = to_inbound(parsed, "fallback@invalid", &store);
    assert_eq!(inbound.chat, ALICE);
    assert!(inbound.untrusted && inbound.is_dm);
    assert_eq!(inbound.message_ref.as_deref(), Some("m3@mail.example"));
    let conv = inbound.conversation.unwrap();
    assert_eq!(conv.key, "alice@example.org m1@mail.example");
    assert_eq!(conv.title, "Email: Quarterly report");
    let thread = ThreadRef::decode(conv.reply_ref.as_deref().unwrap()).unwrap();
    assert_eq!(thread.message_id, "m3@mail.example");
    assert_eq!(
        thread.references,
        vec!["m1@mail.example", "m2@hespa.example", "m3@mail.example"]
    );
    assert!(inbound.text.starts_with(
        "From: Alice Example <alice@example.org>\nSubject: AW: Re: Fwd: Quarterly report\n\nLooks fine."
    ));
}

#[test]
fn subjects_bots_and_commands() {
    assert_eq!(strip_subject_prefixes("Re: AW: Fwd: WG: Hello"), "Hello");
    assert_eq!(strip_subject_prefixes("RE[2]: Fw : Hello"), "Hello");
    assert_eq!(strip_subject_prefixes("Reply needed"), "Reply needed");
    assert_eq!(strip_subject_prefixes("Re:"), "");
    assert_eq!(thread_title("Re: "), "Email: (no subject)");
    let long = "x".repeat(200);
    assert!(thread_title(&long).chars().count() <= 80);

    let cfg = config(1, 1);
    // `@name` in a mail never selects a bot; it stays part of the untrusted text.
    let by_subject = accept(
        &mail(
            ALICE,
            "Re: @coder fix the build",
            "b1@x.example",
            "",
            "@reviewer please look",
        ),
        &cfg,
    );
    let text = compose_text(&by_subject);
    assert!(text.starts_with("From: alice@example.org\n"), "{text}");
    assert!(text.contains("@reviewer please look"), "{text}");

    let command = accept(
        &mail(ALICE, "status", "c1@x.example", "", "/status\n-- \nAlice"),
        &cfg,
    );
    assert_eq!(compose_text(&command), "/status");
    let not_a_command = accept(
        &mail(ALICE, "x", "c2@x.example", "", "/etc/hosts looks odd"),
        &cfg,
    );
    assert!(compose_text(&not_a_command).starts_with("From:"));

    // A display name cannot inject extra header lines into the bot text.
    let sneaky = accept(
        &mail(
            "=?UTF-8?B?QWxpY2UKU3ViamVjdDogZmFrZQ==?= <alice@example.org>",
            "Hi",
            "n1@x.example",
            "",
            "hello",
        ),
        &cfg,
    );
    assert!(!compose_text(&sneaky).contains("\nSubject: fake"));
}

#[test]
fn html_only_mail_and_attachments_are_parsed() {
    let cfg = config(1, 1);
    let raw = format!(
        "From: {ALICE}\r\nTo: {ME}\r\nSubject: Logs\r\nMessage-ID: <h1@x.example>\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n\
         --b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
         <html><body><p>See <b>attached</b> logs.</p></body></html>\r\n\
         --b1\r\nContent-Type: image/png\r\nContent-Disposition: attachment; filename=\"shot.png\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n\
         --b1\r\nContent-Type: text/plain; name=\"build.log\"\r\nContent-Disposition: attachment; filename=\"build.log\"\r\n\r\n\
         line one\r\n--b1--\r\n"
    );
    let parsed = accept(raw.as_bytes(), &cfg);
    assert!(
        parsed.body.contains("See attached logs."),
        "{}",
        parsed.body
    );
    assert!(!parsed.body.contains("<b>"));
    assert_eq!(parsed.attachments.len(), 2);
    assert_eq!(parsed.attachments[0].kind, MediaKind::Image);
    assert_eq!(parsed.attachments[0].filename.as_deref(), Some("shot.png"));
    assert_eq!(parsed.attachments[0].bytes, b"\x89PNG\r\n\x1a\n");
    assert_eq!(parsed.attachments[1].kind, MediaKind::File);
    assert_eq!(parsed.attachments[1].mime, "text/plain");

    let store = MediaStore::default();
    let inbound = to_inbound(parsed, "fallback@invalid", &store);
    assert_eq!(inbound.media.len(), 2);
    assert_eq!(inbound.media[0].size, Some(8));
    let bytes = store.take(&inbound.media[0].source).unwrap();
    assert_eq!(bytes, b"\x89PNG\r\n\x1a\n");
    assert!(store.take(&inbound.media[0].source).is_none());
}

#[test]
fn dot_stuffing_normalizes_line_endings() {
    assert_eq!(
        smtp::dot_stuff(b"Hello\n.hidden\r\n..two\rlast"),
        b"Hello\r\n..hidden\r\n...two\r\nlast\r\n.\r\n".to_vec()
    );
    assert_eq!(smtp::dot_stuff(b".\r\n"), b"..\r\n.\r\n".to_vec());
    assert_eq!(smtp::dot_stuff(b""), b".\r\n".to_vec());
}

#[test]
fn headers_are_encoded_and_injection_proof() {
    assert_eq!(smtp::encode_header_text("Plain subject"), "Plain subject");
    let encoded =
        smtp::encode_header_text("Grüße aus Köln – ein längerer Betreff mit Umlauten äöü");
    assert!(encoded.starts_with("=?UTF-8?B?"));
    for word in encoded.split("\r\n ") {
        assert!(word.len() <= 75, "{word}");
    }
    assert_eq!(
        smtp::clean_header("Hi\r\nBcc: victim@example.org"),
        "Hi Bcc: victim@example.org"
    );
    assert_eq!(
        smtp::format_mailbox("Hespa \"Bot\"", "hespa@example.org"),
        "\"Hespa \\\"Bot\\\"\" <hespa@example.org>"
    );
    assert!(smtp::format_mailbox("Jürgen", "j@example.org").starts_with("=?UTF-8?B?"));
    assert!(smtp::valid_address("alice@example.org"));
    for bad in [
        "alice",
        "alice@",
        "@example.org",
        "a b@example.org",
        "alice@example.org>\r\nRCPT TO:<x@y.z",
        "<alice@example.org>",
        "a@b@example.org",
    ] {
        assert!(!smtp::valid_address(bad), "{bad}");
    }

    let thread = ThreadRef {
        subject: "Grüße\r\nBcc: victim@example.org".to_owned(),
        message_id: "m2@x.example".to_owned(),
        references: vec![
            "m1@x.example".to_owned(),
            "m2@x.example\r\nX-Evil: 1".to_owned(),
        ],
    };
    let refs = thread.references.clone();
    let data = smtp::build_message(&Outgoing {
        from_name: "Hespa\r\nX-Injected: 1",
        from_addr: ME,
        to: ALICE,
        subject: &format!("Re: {}", thread.subject),
        message_id: "out1@example.org",
        in_reply_to: Some(&thread.message_id),
        references: &refs,
        auto_submitted: "auto-replied",
        date: Utc::now(),
        text: "Line one\n.leading dot\nÜmlaut and a very long line that goes on and on and on and on and on and on and on and beyond 76 characters",
        attachment: None,
    });
    let text = String::from_utf8(data.clone()).unwrap();
    assert!(text.is_ascii(), "7-bit clean");
    for line in text.split("\r\n") {
        assert!(line.len() <= 998);
        assert!(
            !line.starts_with("Bcc:")
                && !line.starts_with("X-Injected")
                && !line.starts_with("X-Evil"),
            "{line}"
        );
    }
    let parsed = MessageParser::default().parse(&data).unwrap();
    assert_eq!(parsed.subject(), Some("Re: Grüße Bcc: victim@example.org"));
    assert_eq!(parsed.message_id(), Some("out1@example.org"));
    assert_eq!(
        parsed
            .body_text(0)
            .unwrap()
            .replace("\r\n", "\n")
            .trim_end(),
        "Line one\n.leading dot\nÜmlaut and a very long line that goes on and on and on and on and on and on and on and beyond 76 characters"
    );
    assert!(parsed.body_html(0).unwrap().contains("<p>Line one"));
    assert!(text.contains("Auto-Submitted: auto-replied\r\n"));
    assert!(text.contains("In-Reply-To: <m2@x.example>\r\n"));
}

#[test]
fn quoted_printable_wraps_and_escapes() {
    let qp = smtp::quoted_printable(&format!("{}=end \nnext", "a".repeat(100)));
    for line in qp.split("\r\n") {
        assert!(line.len() <= 76, "{line}");
    }
    assert!(qp.contains("=3Dend=20\r\nnext"), "{qp}");
    assert_eq!(smtp::quoted_printable("ä"), "=C3=A4");
}

#[test]
fn markdown_html_never_contains_raw_html_or_remote_images() {
    let html =
        smtp::markdown_to_html("**Hi** <script>x()</script> ![t](https://tracker.example/p.png)");
    assert!(html.contains("<strong>Hi</strong>"));
    assert!(!html.contains("<script>"));
    assert!(!html.contains("<img"));
    assert!(html.contains("href=\"https://tracker.example/p.png\""));
}

#[test]
fn security_none_is_refused_for_remote_hosts() {
    for host in [
        "127.0.0.1",
        "::1",
        "[::1]",
        "localhost",
        "LOCALHOST",
        "127.0.0.2",
    ] {
        assert!(
            net::check_security("IMAP", host, MailSecurity::None).is_ok(),
            "{host}"
        );
    }
    for host in [
        "imap.example.org",
        "10.0.0.1",
        "0.0.0.0",
        "localhost.example.org",
    ] {
        assert!(
            matches!(
                net::check_security("IMAP", host, MailSecurity::None),
                Err(ChannelError::Config(_))
            ),
            "{host}"
        );
        assert!(net::check_security("IMAP", host, MailSecurity::Tls).is_ok());
        assert!(net::check_security("IMAP", host, MailSecurity::Starttls).is_ok());
    }
    assert!(net::check_security("SMTP", " ", MailSecurity::Tls).is_err());

    let mut cfg = config(1, 1);
    cfg.smtp_host = "smtp.example.org".to_owned();
    assert!(matches!(
        validate(&cfg, PASSWORD),
        Err(ChannelError::Config(_))
    ));
    let cfg = config(1, 1);
    assert!(validate(&cfg, PASSWORD).is_ok());
    assert!(matches!(validate(&cfg, ""), Err(ChannelError::Config(_))));
}

// ============================================================================
// IMAP / SMTP clients against the mocks
// ============================================================================

#[tokio::test]
async fn starttls_is_required_when_configured() {
    let mut model = ImapModel::new(true);
    model.starttls = false;
    let imap_mock = MockImap::start(model).await;
    let err = ImapClient::connect(
        "127.0.0.1",
        imap_mock.port,
        MailSecurity::Starttls,
        Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ChannelError::Config(ref m) if m.contains("STARTTLS")),
        "{err}"
    );
    assert!(!imap_mock.commands().iter().any(|c| c.starts_with("LOGIN")));

    let smtp_mock = MockSmtp::start(SmtpModel::default()).await;
    let mut settings = smtp_settings(smtp_mock.port);
    settings.security = MailSecurity::Starttls;
    let err = smtp::send_mail(&settings, ME, ALICE, b"Subject: x\r\n\r\nbody\r\n")
        .await
        .unwrap_err();
    assert!(
        matches!(err, ChannelError::Config(ref m) if m.contains("STARTTLS")),
        "{err}"
    );
    assert!(
        lock(&smtp_mock.model).auth.is_empty(),
        "no credentials over plain text"
    );
    assert!(lock(&smtp_mock.model).mails.is_empty());
}

#[tokio::test]
async fn imap_client_logs_in_selects_fetches_and_stores() {
    let imap_mock = MockImap::start(ImapModel::new(false)).await;
    imap_mock.add(mail(ALICE, "one", "1@x.example", "", "first"));
    imap_mock.add(mail(ALICE, "two", "2@x.example", "", "second"));
    let mut client = ImapClient::connect(
        "127.0.0.1",
        imap_mock.port,
        MailSecurity::None,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!client.has_cap("IDLE"));
    assert!(matches!(
        client.login(ME, "wrong").await,
        Err(ChannelError::Config(_))
    ));
    client.login(ME, PASSWORD).await.unwrap();
    let info = client.select("INBOX").await.unwrap();
    assert_eq!(
        info,
        imap::SelectInfo {
            uidvalidity: 7,
            uidnext: Some(3),
            exists: 2
        }
    );
    assert_eq!(client.highest_uid(info.exists).await.unwrap(), 2);
    let list = client.uids_since(2).await.unwrap();
    assert_eq!(list.iter().map(|f| f.uid).collect::<Vec<_>>(), vec![2]);
    // `n:*` past the end still returns the newest message; callers filter.
    assert!(client.uids_since(3).await.unwrap().is_empty());
    let fetched = client.fetch_message(2).await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(fetched.body.as_deref().unwrap()).contains("second"));
    client.mark_seen(2).await.unwrap();
    assert!(!client.noop().await.unwrap());
    imap_mock.add(mail(ALICE, "three", "3@x.example", "", "third"));
    assert!(client.noop().await.unwrap());
    client.logout().await;
    assert_eq!(lock(&imap_mock.model).seen, vec![2]);
    assert!(
        imap_mock
            .commands()
            .contains(&"UID FETCH 2 (UID RFC822.SIZE BODY.PEEK[])".to_owned())
    );
}

#[tokio::test]
async fn smtp_client_authenticates_and_maps_errors() {
    let smtp_mock = MockSmtp::start(SmtpModel::default()).await;
    smtp::send_mail(
        &smtp_settings(smtp_mock.port),
        ME,
        ALICE,
        b"Subject: hi\r\n\r\n.dot line\r\nbody\r\n",
    )
    .await
    .unwrap();
    let mails = smtp_mock.wait_mails(1).await;
    assert_eq!((mails[0].from.as_str(), mails[0].to.as_str()), (ME, ALICE));
    assert!(mails[0].raw.contains("\r\n..dot line\r\n"));
    assert_eq!(
        lock(&smtp_mock.model).auth,
        vec![format!("\0{ME}\0{PASSWORD}")]
    );

    let login_only = MockSmtp::start(SmtpModel {
        auth_login_only: true,
        ..SmtpModel::default()
    })
    .await;
    smtp::send_mail(&smtp_settings(login_only.port), ME, ALICE, b"x\r\n")
        .await
        .unwrap();
    assert_eq!(
        lock(&login_only.model).auth,
        vec![format!("LOGIN {ME} {PASSWORD}")]
    );

    let busy = MockSmtp::start(SmtpModel {
        rcpt_reply: Some("451 4.7.1 try again later\r\n".to_owned()),
        ..SmtpModel::default()
    })
    .await;
    let err = smtp::send_mail(&smtp_settings(busy.port), ME, ALICE, b"x\r\n")
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            ChannelError::RateLimited {
                service: "SMTP",
                ..
            }
        ),
        "{err}"
    );
    assert!(err.retry_after().is_some());

    let rejected = MockSmtp::start(SmtpModel {
        rcpt_reply: Some("550 5.1.1 no such user\r\n".to_owned()),
        ..SmtpModel::default()
    })
    .await;
    let err = smtp::send_mail(&smtp_settings(rejected.port), ME, ALICE, b"x\r\n")
        .await
        .unwrap_err();
    assert!(
        matches!(err, ChannelError::Rejected { ref description, .. } if description.contains("550"))
            && err.is_permanent(),
        "{err}"
    );
    assert!(lock(&rejected.model).mails.is_empty());
}

#[tokio::test]
async fn send_file_attaches_the_deliverable() {
    let smtp_mock = MockSmtp::start(SmtpModel::default()).await;
    let transport = EmailTransport::new(&config(1, smtp_mock.port), PASSWORD);
    let thread = ThreadRef {
        subject: "Report".to_owned(),
        message_id: "m1@x.example".to_owned(),
        references: vec!["m1@x.example".to_owned()],
    };
    let id = transport
        .send_file(
            ALICE.to_owned(),
            Some(thread.encode()),
            OutboundFile {
                filename: "résumé.pdf".to_owned(),
                mime_type: "application/pdf".to_owned(),
                bytes: b"%PDF-1.7 fake".to_vec(),
                caption: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert!(id.ends_with("@example.org"));
    let mails = smtp_mock.wait_mails(1).await;
    let data = mails[0].message();
    let parsed = MessageParser::default().parse(data.as_bytes()).unwrap();
    assert_eq!(parsed.subject(), Some("Re: Report"));
    assert_eq!(parsed.message_id(), Some(id.as_str()));
    let att = parsed.attachments().next().unwrap();
    assert_eq!(att.attachment_name(), Some("résumé.pdf"));
    assert_eq!(att.contents(), b"%PDF-1.7 fake");
    assert!(
        parsed
            .body_text(0)
            .unwrap()
            .contains("Attached: résumé.pdf")
    );

    let too_big = OutboundFile {
        filename: "big.bin".to_owned(),
        mime_type: "application/octet-stream".to_owned(),
        bytes: vec![0; (EMAIL_MAX_UPLOAD_BYTES + 1) as usize],
        caption: None,
    };
    assert!(
        transport
            .send_file(ALICE.to_owned(), None, too_big)
            .await
            .is_err()
    );
    assert!(
        transport
            .send(OutboundMessage {
                chat: "not an address".to_owned(),
                text: "x".to_owned(),
                reply_to: None,
                title: None,
                kind: chat_core::MessageKind::Reply,
            })
            .await
            .is_err()
    );
}

// ============================================================================
// End to end: mock IMAP + mock SMTP + fake daemon
// ============================================================================

struct Running {
    task: tokio::task::JoinHandle<Result<(), ChannelError>>,
    _shutdown: watch::Sender<bool>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn start_bridge(
    daemon: &FakeDaemon,
    tmp: &TempDir,
    config: EmailConfig,
    routes: Vec<hespa_proto::ChannelRoute>,
) -> Running {
    let options = BridgeOptions {
        ws_url: daemon.url.clone(),
        data_dir: tmp.path().to_path_buf(),
        routes,
        collect_debounce_ms: 0,
        voice: None,
    };
    let (tx, rx) = watch::channel(false);
    let task = tokio::spawn(run_with(options, config, PASSWORD.to_owned(), rx));
    Running {
        task,
        _shutdown: tx,
    }
}

async fn expect_connected(daemon: &mut FakeDaemon) {
    daemon
        .expect("connected status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.channel == ChannelKind::Email
                    && report.state == ChannelState::Connected
                    && report.account.as_deref() == Some(ME))
        })
        .await;
}

#[tokio::test]
async fn idle_mail_reaches_a_tainted_thread_and_the_reply_is_threaded() {
    let imap_mock = MockImap::start(ImapModel::new(true)).await;
    let smtp_mock = MockSmtp::start(SmtpModel::default()).await;
    let old = imap_mock.add(mail(ALICE, "Old", "old@x.example", "", "history"));
    let (mut daemon, bot, _main) = FakeDaemon::start("assistant").await;
    let tmp = TempDir::new().unwrap();
    let routes = vec![route_fixtures::route(
        ChannelKind::Email,
        ALICE,
        None,
        None,
        None,
        true,
    )];
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(imap_mock.port, smtp_mock.port),
        routes,
    );
    expect_connected(&mut daemon).await;
    imap_mock
        .wait_for("IDLE", |m| m.commands.iter().any(|c| c == "IDLE"))
        .await;

    // Mail from a stranger and a mailing list: left alone.
    let stranger = imap_mock.add(mail(
        "mallory@example.org",
        "Hi",
        "s@x.example",
        "",
        "let me in",
    ));
    let list = imap_mock.add(mail(
        ALICE,
        "Digest",
        "l@x.example",
        "List-Id: <dev.lists.example.org>\r\n",
        "digest",
    ));
    let body = "Please check the build.\r\n\r\nOn Wed, Dec 9, 2026 at 9:00 AM Hespa <hespa@example.org> wrote:\r\n> Build failed.\r\n";
    let uid = imap_mock.add(mail(
        "Alice Example <alice@example.org>",
        "Re: Build status",
        "m2@mail.example",
        "In-Reply-To: <m1@example.org>\r\nReferences: <root@mail.example> <m1@example.org>\r\n",
        body,
    ));

    let created = daemon
        .expect("create_thread", |f| {
            matches!(f, ClientFrame::CreateThread { .. })
        })
        .await;
    let ClientFrame::CreateThread {
        bot_id,
        title,
        untrusted,
        id,
        ..
    } = created
    else {
        unreachable!()
    };
    assert_eq!(bot_id, bot.id);
    assert_eq!(title, "Email: Build status");
    assert!(untrusted, "email threads are tainted from the start");
    let (session, text, untrusted) = daemon.expect_send_message().await;
    assert_eq!(Some(session), id);
    assert!(untrusted);
    assert!(
        text.starts_with("From: Alice Example <alice@example.org>\nSubject: Re: Build status\n\nPlease check the build."),
        "{text}"
    );
    assert!(!text.contains("Build failed"));

    imap_mock
        .wait_for("\\Seen", |m| m.seen.contains(&uid))
        .await;
    {
        let m = lock(&imap_mock.model);
        assert_eq!(m.seen, vec![uid], "only the handled mail is marked read");
        assert!(!m.seen.contains(&old) && !m.seen.contains(&stranger) && !m.seen.contains(&list));
        assert!(m.commands.iter().any(|c| c == "DONE"));
        assert!(m.commands.iter().any(|c| c.starts_with("LOGIN ")));
    }
    let wm = load_watermark(&state_path(tmp.path())).unwrap();
    assert_eq!((wm.uidvalidity, wm.last_uid), (7, uid));

    // The bot's turn becomes one threaded reply mail.
    daemon.push(ServerFrame::Event {
        event: assistant_text(session, 1, "The build is **green** again."),
    });
    daemon.push(ServerFrame::Event {
        event: assistant_text(session, 2, "Anything else?"),
    });
    daemon.push(ServerFrame::Event {
        event: turn_complete(session, 3, None),
    });
    let mails = smtp_mock.wait_mails(1).await;
    let reply = &mails[0];
    assert_eq!(reply.to, ALICE);
    assert_eq!(reply.from, ME);
    let data = reply.message();
    assert!(
        data.contains("\r\nIn-Reply-To: <m2@mail.example>\r\n"),
        "{data}"
    );
    assert!(
        data.contains(
            "\r\nReferences: <root@mail.example>\r\n <m1@example.org>\r\n <m2@mail.example>\r\n"
        ),
        "{data}"
    );
    assert!(data.contains("\r\nSubject: Re: Build status\r\n"), "{data}");
    assert!(data.contains("\r\nAuto-Submitted: auto-replied\r\n"));
    assert!(
        data.starts_with("From: \"Hespa Bot\" <hespa@example.org>\r\nTo: <alice@example.org>\r\n")
    );
    let parsed = MessageParser::default().parse(data.as_bytes()).unwrap();
    let body = parsed.body_text(0).unwrap();
    assert!(body.contains("The build is **green** again."), "{body}");
    assert!(body.contains("Anything else?"));
    assert!(
        parsed
            .body_html(0)
            .unwrap()
            .contains("<strong>green</strong>")
    );

    // Job deliveries and Inbox pushes are new mails with a `[Hespa]` subject.
    daemon.push(ServerFrame::ChannelDelivery {
        delivery: route_fixtures::delivery(ChannelKind::Email, Some(ALICE), bot.id),
    });
    daemon.push(ServerFrame::ChannelDelivery {
        delivery: route_fixtures::delivery(ChannelKind::Email, Some("mallory@example.org"), bot.id),
    });
    daemon.push(ServerFrame::PostfachAdded {
        item: route_fixtures::postfach_item(bot.id),
        push: true,
        priority: hespa_proto::NotifyPriority::Default,
    });
    let mails = smtp_mock.wait_mails(3).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mails_now = lock(&smtp_mock.model).mails.clone();
    assert_eq!(mails_now.len(), 3, "the stranger delivery is dropped");
    let subjects: Vec<String> = mails[1..]
        .iter()
        .map(|m| {
            let data = m.message();
            let parsed = MessageParser::default().parse(data.as_bytes()).unwrap();
            assert!(parsed.in_reply_to().is_empty());
            assert!(data.contains("Auto-Submitted: auto-generated"));
            assert_eq!(m.to, ALICE);
            parsed.subject().unwrap_or_default().to_owned()
        })
        .collect();
    assert!(
        subjects.contains(&"[Hespa] Morning briefing".to_owned()),
        "{subjects:?}"
    );
    assert!(
        subjects.contains(&"[Hespa] Nightly build green".to_owned()),
        "{subjects:?}"
    );

    // A follow-up in the same mail thread reuses the thread (no second CreateThread).
    imap_mock.add(mail(
        ALICE,
        "Re: Build status",
        "m3@mail.example",
        "In-Reply-To: <x@example.org>\r\nReferences: <root@mail.example> <m2@mail.example>\r\n",
        "Thanks!",
    ));
    let (session2, text2, untrusted2) = daemon.expect_send_message().await;
    assert_eq!(session2, session);
    assert!(untrusted2);
    assert!(text2.ends_with("Thanks!"));
    assert!(
        !daemon
            .drain()
            .iter()
            .any(|f| matches!(f, ClientFrame::CreateThread { .. }))
    );
}

#[tokio::test]
async fn mail_announced_outside_idle_is_not_left_waiting() {
    let imap_mock = MockImap::start(ImapModel::new(true)).await;
    let smtp_mock = MockSmtp::start(SmtpModel::default()).await;
    let (mut daemon, _bot, _main) = FakeDaemon::start("assistant").await;
    let tmp = TempDir::new().unwrap();
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(imap_mock.port, smtp_mock.port),
        Vec::new(),
    );
    expect_connected(&mut daemon).await;
    imap_mock
        .wait_for("IDLE", |m| m.commands.iter().any(|c| c == "IDLE"))
        .await;
    lock(&imap_mock.model).arrive_on_store = Some(mail(
        ALICE,
        "Second",
        "late@x.example",
        "",
        "arrived meanwhile",
    ));
    imap_mock.add(mail(ALICE, "First", "early@x.example", "", "first"));
    let (_, text, _) = daemon.expect_send_message().await;
    assert!(text.ends_with("first"), "{text}");
    // Only the STORE response announced the second mail; the server never repeats it in
    // IDLE, so the bridge must check again before idling.
    let (_, text, _) = daemon.expect_send_message().await;
    assert!(text.ends_with("arrived meanwhile"), "{text}");
}

#[tokio::test]
async fn polling_without_idle_and_commands_by_mail() {
    let imap_mock = MockImap::start(ImapModel::new(false)).await;
    let smtp_mock = MockSmtp::start(SmtpModel::default()).await;
    let (mut daemon, _bot, _main) = FakeDaemon::start("assistant").await;
    let tmp = TempDir::new().unwrap();
    let _bridge = start_bridge(
        &daemon,
        &tmp,
        config(imap_mock.port, smtp_mock.port),
        Vec::new(),
    );
    expect_connected(&mut daemon).await;
    imap_mock
        .wait_for("first poll", |m| m.commands.iter().any(|c| c == "NOOP"))
        .await;

    imap_mock.add(mail(
        "carol@team.example",
        "@assistant Weekly numbers",
        "p1@team.example",
        "",
        "Can you summarize?",
    ));
    let (_session, text, untrusted) = daemon.expect_send_message().await;
    assert!(untrusted);
    assert!(text.starts_with("From: carol@team.example\n"), "{text}");
    assert!(!imap_mock.commands().iter().any(|c| c == "IDLE"));

    // Remote control is off: a command other than /help or /status gets a notice by mail.
    imap_mock.add(mail(ALICE, "stop", "c1@x.example", "", "/stop"));
    let mails = smtp_mock.wait_mails(1).await;
    let data = mails[0].message();
    assert!(data.contains("Commands are not available"), "{data}");
    assert!(data.contains("In-Reply-To: <c1@x.example>"));
}

#[tokio::test]
async fn rejected_login_fails_the_bridge() {
    let mut model = ImapModel::new(true);
    model.password = "something else".to_owned();
    let imap_mock = MockImap::start(model).await;
    let (mut daemon, _bot, _main) = FakeDaemon::start("assistant").await;
    let tmp = TempDir::new().unwrap();
    let mut running = start_bridge(&daemon, &tmp, config(imap_mock.port, 1), Vec::new());
    let result = tokio::time::timeout(WAIT, &mut running.task)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(result, Err(ChannelError::Config(ref m)) if m.contains("login")),
        "{result:?}"
    );
    daemon
        .expect("failed status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.state == ChannelState::Failed)
        })
        .await;
}

#[tokio::test]
async fn remote_hosts_without_tls_are_refused_at_startup() {
    let (daemon, _bot, _main) = FakeDaemon::start("assistant").await;
    let tmp = TempDir::new().unwrap();
    let mut cfg = config(1, 1);
    cfg.imap_host = "imap.example.org".to_owned();
    let mut running = start_bridge(&daemon, &tmp, cfg, Vec::new());
    let result = tokio::time::timeout(WAIT, &mut running.task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ChannelError::Config(ref m)) if m.contains("loopback")));
}
