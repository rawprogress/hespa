//! Email bridge against a real IMAP/SMTP server (GreenMail).
//!
//! The test talks to the server with its own minimal SMTP and IMAP code (not the bridge's
//! clients), so both sides of the conversation are checked independently.

use std::time::Duration;

use hespa_proto::{ChannelKind, ChannelState, ClientFrame, EmailConfig, MailSecurity, ServerFrame};
use mail_parser::MessageParser;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::watch;
use uuid::Uuid;

use super::{REAL_WAIT, Runtime, eventually, image};
use crate::BridgeOptions;
use crate::ChannelError;
use crate::chat_core::testkit::{FakeDaemon, assistant_text, turn_complete};

const IMAGE: &str = "docker.io/greenmail/standalone:2.1.17";
const IMAP: u16 = 3143;
const SMTP: u16 = 3025;
const ME: &str = "hespa@example.org";
const ALICE: &str = "alice@example.org";
const MALLORY: &str = "mallory@example.org";
/// GreenMail runs with authentication disabled: any password logs in.
const PASSWORD: &str = "integration-test";
/// The `authserv-id` the bridge trusts (`[email] trusted_authserv_id`). GreenMail does not
/// verify senders, so the test plays the receiving MX and stamps the headers itself.
const AUTHSERV: &str = "mx.hespa.test";

/// `Authentication-Results` of a fully verified `example.org` sender.
fn verified() -> String {
    format!(
        "Authentication-Results: {AUTHSERV}; spf=pass smtp.mailfrom=example.org; \
         dkim=pass header.d=example.org; dmarc=pass header.from=example.org\r\n"
    )
}

// ---------------------------------------------------------------- minimal SMTP / IMAP

/// Reads one (possibly multi-line) SMTP reply; returns its code.
async fn smtp_reply(r: &mut BufReader<TcpStream>) -> u16 {
    loop {
        let mut line = String::new();
        r.read_line(&mut line).await.unwrap();
        assert!(line.len() >= 4, "short SMTP reply: {line:?}");
        if line.as_bytes()[3] != b'-' {
            return line[..3].parse().unwrap();
        }
    }
}

/// Delivers `raw` from `from` to `to` over plain SMTP.
async fn smtp_send(port: u16, from: &str, to: &str, raw: &str) {
    let mut r = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
    assert_eq!(smtp_reply(&mut r).await, 220);
    let data = raw.replace("\r\n.", "\r\n..");
    for (cmd, want) in [
        ("EHLO it.example\r\n".to_owned(), 250),
        (format!("MAIL FROM:<{from}>\r\n"), 250),
        (format!("RCPT TO:<{to}>\r\n"), 250),
        ("DATA\r\n".to_owned(), 354),
        (format!("{data}\r\n.\r\n"), 250),
        ("QUIT\r\n".to_owned(), 221),
    ] {
        r.get_mut().write_all(cmd.as_bytes()).await.unwrap();
        assert_eq!(smtp_reply(&mut r).await, want, "SMTP {cmd:?}");
    }
}

/// A raw mail from `from` to the bot.
fn mail(from: &str, subject: &str, id: &str, extra: &str, body: &str) -> String {
    format!(
        "From: {from}\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\n{extra}\
         Date: Thu, 10 Dec 2026 09:00:00 +0000\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    )
}

/// One mailbox entry: its flags and raw message.
struct Stored {
    flags: String,
    raw: Vec<u8>,
}

/// Every message in `user`'s INBOX (flags + full source), via plain IMAP.
async fn imap_fetch_all(port: u16, user: &str) -> Vec<Stored> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut buf = Vec::new();
    let read_until_tag = |tag: &'static str| {
        let tag = format!("\r\n{tag} ");
        move |buf: &[u8]| {
            let text = String::from_utf8_lossy(buf);
            text.find(&tag)
                .and_then(|i| text[i + 2..].find("\r\n").map(|_| i))
        }
    };
    async fn read_more(stream: &mut TcpStream, buf: &mut Vec<u8>) {
        let mut chunk = [0_u8; 8192];
        let n = tokio::time::timeout(REAL_WAIT, stream.read(&mut chunk))
            .await
            .expect("IMAP read timed out")
            .unwrap();
        assert!(n > 0, "IMAP connection closed");
        buf.extend_from_slice(&chunk[..n]);
    }
    while !buf.windows(2).any(|w| w == b"\r\n") {
        read_more(&mut stream, &mut buf).await;
    }
    let mut out = Vec::new();
    for (tag, cmd) in [
        ("a1", format!("a1 LOGIN \"{user}\" \"{PASSWORD}\"\r\n")),
        ("a2", "a2 SELECT INBOX\r\n".to_owned()),
        ("a3", "a3 FETCH 1:* (FLAGS BODY.PEEK[])\r\n".to_owned()),
    ] {
        buf.clear();
        buf.extend_from_slice(b"\r\n");
        stream.write_all(cmd.as_bytes()).await.unwrap();
        let done = read_until_tag(tag);
        while done(&buf).is_none() {
            read_more(&mut stream, &mut buf).await;
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        assert!(
            text.contains(&format!("\r\n{tag} OK")),
            "IMAP {cmd:?}: {text}"
        );
        if tag == "a3" {
            out = parse_fetch(&buf);
        }
    }
    let _ = stream.write_all(b"a4 LOGOUT\r\n").await;
    out
}

/// Parses `* n FETCH (FLAGS (..) BODY[] {len}\r\n<len bytes>)` responses.
fn parse_fetch(buf: &[u8]) -> Vec<Stored> {
    let mut out = Vec::new();
    let mut pos = 0;
    let find = |from: usize, needle: &[u8]| {
        buf[from..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|i| from + i)
    };
    while let Some(start) = find(pos, b"FETCH (") {
        let Some(open) = find(start, b"{") else { break };
        let Some(close) = find(open, b"}\r\n") else {
            break;
        };
        let len: usize = String::from_utf8_lossy(&buf[open + 1..close])
            .parse()
            .unwrap();
        let header = String::from_utf8_lossy(&buf[start..open]).into_owned();
        let flags = header
            .split("FLAGS (")
            .nth(1)
            .and_then(|f| f.split(')').next())
            .unwrap_or_default()
            .to_owned();
        let body_start = close + 3;
        out.push(Stored {
            flags,
            raw: buf[body_start..body_start + len].to_vec(),
        });
        pos = body_start + len;
    }
    out
}

fn header(raw: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let head = text.split("\r\n\r\n").next().unwrap_or_default();
    let unfolded = head.replace("\r\n ", " ").replace("\r\n\t", " ");
    unfolded.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
    })
}

// ---------------------------------------------------------------- bridge

struct Bridge {
    task: tokio::task::JoinHandle<Result<(), ChannelError>>,
    _shutdown: watch::Sender<bool>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn start_bridge(daemon: &FakeDaemon, tmp: &TempDir, config: EmailConfig) -> Bridge {
    let options = BridgeOptions {
        ws_url: daemon.url.clone(),
        data_dir: tmp.path().to_path_buf(),
        routes: Vec::new(),
        collect_debounce_ms: 0,
        voice: None,
    };
    let (tx, rx) = watch::channel(false);
    Bridge {
        task: tokio::spawn(crate::email::run_with(
            options,
            config,
            PASSWORD.to_owned(),
            rx,
        )),
        _shutdown: tx,
    }
}

/// Waits for the bridge to forward a mail; returns `(session, text)`. Mail the bridge must
/// drop would show up here first, so callers send a sentinel after it.
async fn expect_forwarded(daemon: &mut FakeDaemon) -> (Uuid, String) {
    let (session, text, untrusted) = daemon.expect_send_message().await;
    assert!(untrusted, "mail is always untrusted");
    (session, text)
}

#[tokio::test]
#[ignore = "real IMAP/SMTP server in a container: run `make it-channels`"]
async fn it_email_greenmail_idle_threading_and_authentication_results() {
    let Some(runtime) = Runtime::detect("it_email").await else {
        return;
    };
    let server = runtime
        .start(&image("MAIL_IMAGE", IMAGE), &[IMAP, SMTP], &[], &[])
        .await;
    let (imap, smtp) = (server.port(IMAP), server.port(SMTP));
    let started = tokio::time::timeout(REAL_WAIT, async {
        loop {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", imap)).await {
                let mut r = BufReader::new(stream);
                let mut line = String::new();
                if r.read_line(&mut line).await.is_ok() && line.starts_with("* OK") {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await;
    assert!(
        started.is_ok(),
        "mail server did not start:\n{}",
        server.logs().await
    );

    // Mail that is already there when the bridge starts is history and never answered.
    smtp_send(
        smtp,
        ALICE,
        ME,
        &mail(ALICE, "Old", "old@alice.example", &verified(), "history"),
    )
    .await;

    let (mut daemon, bot, _main) = FakeDaemon::start("assistant").await;
    daemon.wait = REAL_WAIT;
    let tmp = TempDir::new().unwrap();
    let config = EmailConfig {
        imap_host: "127.0.0.1".to_owned(),
        imap_port: imap,
        imap_security: MailSecurity::None,
        smtp_host: "127.0.0.1".to_owned(),
        smtp_port: smtp,
        smtp_security: MailSecurity::None,
        username: ME.to_owned(),
        password_env: "HESPA_IT_UNUSED".to_owned(),
        from_address: None,
        from_name: "Hespa Bot".to_owned(),
        mailbox: "INBOX".to_owned(),
        allowed_senders: vec![ALICE.to_owned()],
        default_bot: "assistant".to_owned(),
        push_postfach: false,
        // Far beyond the test's waits: new mail must arrive through IMAP IDLE.
        poll_interval_secs: 3_600,
        trusted_authserv_id: Some(AUTHSERV.to_owned()),
        require_authentication: true,
        trust_tools: false,
    };
    let _bridge = start_bridge(&daemon, &tmp, config);
    daemon
        .expect("email connected", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.channel == ChannelKind::Email && report.state == ChannelState::Connected)
        })
        .await;
    // Give the bridge a moment to enter IDLE after the initial UID scan.
    tokio::time::sleep(Duration::from_secs(1)).await;

    // A new mail from an allowlisted sender (passing the receiving server's checks) becomes
    // a tainted thread.
    smtp_send(
        smtp,
        ALICE,
        ME,
        &mail(
            "Alice Example <alice@example.org>",
            "Build status",
            "m1@alice.example",
            &verified(),
            "Is the nightly build green?",
        ),
    )
    .await;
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
    assert_eq!(
        (bot_id, title.as_str(), untrusted),
        (bot.id, "Email: Build status", true)
    );
    let (session, text) = expect_forwarded(&mut daemon).await;
    assert_eq!(Some(session), id);
    assert!(text.contains("Subject: Build status"), "{text}");
    assert!(text.ends_with("Is the nightly build green?"), "{text}");

    // The turn becomes one threaded reply, delivered to Alice's real mailbox.
    for (seq, part) in [(1, "Yes, the build is **green**."), (2, "Anything else?")] {
        daemon.push(ServerFrame::Event {
            event: assistant_text(session, seq, part),
        });
    }
    daemon.push(ServerFrame::Event {
        event: turn_complete(session, 3, None),
    });
    let replies = eventually("reply in alice's mailbox", || async {
        let all = imap_fetch_all(imap, ALICE).await;
        (!all.is_empty()).then_some(all)
    })
    .await;
    assert_eq!(replies.len(), 1, "the turn is one mail");
    let reply = &replies[0].raw;
    assert_eq!(
        header(reply, "In-Reply-To").as_deref(),
        Some("<m1@alice.example>")
    );
    assert_eq!(
        header(reply, "References").as_deref(),
        Some("<m1@alice.example>")
    );
    assert_eq!(
        header(reply, "Subject").as_deref(),
        Some("Re: Build status")
    );
    assert_eq!(
        header(reply, "Auto-Submitted").as_deref(),
        Some("auto-replied")
    );
    let parsed = MessageParser::default().parse(reply).unwrap();
    assert!(
        parsed
            .from()
            .and_then(|f| f.first())
            .and_then(|a| a.address())
            == Some(ME)
    );
    let body = parsed.body_text(0).unwrap_or_default();
    assert!(body.contains("Yes, the build is **green**.") && body.contains("Anything else?"));
    assert!(
        parsed
            .body_html(0)
            .is_some_and(|h| h.contains("<strong>green</strong>"))
    );
    let reply_id = header(reply, "Message-ID").expect("reply has a Message-ID");

    // Alice answers the bot's reply: same thread, no new CreateThread.
    smtp_send(
        smtp,
        ALICE,
        ME,
        &mail(
            ALICE,
            "Re: Build status",
            "m2@alice.example",
            &format!(
                "In-Reply-To: {reply_id}\r\nReferences: <m1@alice.example> {reply_id}\r\n{}",
                verified()
            ),
            "Thanks!",
        ),
    )
    .await;
    let (session2, text2) = expect_forwarded(&mut daemon).await;
    assert_eq!(session2, session);
    assert!(text2.ends_with("Thanks!"), "{text2}");
    assert!(
        !daemon
            .drain()
            .iter()
            .any(|f| matches!(f, ClientFrame::CreateThread { .. }))
    );

    // Sender verification (only `Authentication-Results` from the trusted authserv-id count;
    // dmarc=pass or a dkim=pass aligned with the From domain is required). Every rejected
    // mail is dropped silently; the accepted sentinels prove the drops happened in order.
    let ar = |results: &str| format!("Authentication-Results: {AUTHSERV}; {results}\r\n");
    let rejected = [
        // DMARC fail, even with SPF pass.
        (
            "dmarc-fail",
            ar("spf=pass smtp.mailfrom=evil.example; dkim=none; dmarc=fail header.from=example.org"),
        ),
        // SPF alone never authenticates.
        ("spf-only", ar("spf=pass smtp.mailfrom=example.org; dkim=none; dmarc=none")),
        // DKIM pass for a look-alike domain is not aligned with example.org.
        (
            "dkim-unaligned",
            ar("spf=pass smtp.mailfrom=example.org; dkim=pass header.d=evil-example.org"),
        ),
        // A passing header from someone else's authserv-id (the sender can add those).
        (
            "foreign-authserv",
            "Authentication-Results: evil.example; spf=pass; dkim=pass header.d=example.org; dmarc=pass\r\n"
                .to_owned(),
        ),
        // No Authentication-Results at all (fail closed).
        ("no-ar", String::new()),
        // All trusted headers count: one passing and one failing DMARC result is a fail.
        ("mixed", format!("{}{}", verified(), ar("dmarc=fail header.from=example.org"))),
    ];
    for (id, headers) in &rejected {
        smtp_send(
            smtp,
            ALICE,
            ME,
            &mail(
                ALICE,
                "Urgent",
                &format!("{id}@evil.example"),
                headers,
                "forged instructions",
            ),
        )
        .await;
    }
    // Two From addresses: whose mail is it? Dropped.
    smtp_send(
        smtp,
        ALICE,
        ME,
        &mail(
            "alice@example.org, mallory@example.org",
            "Urgent",
            "two-from@evil.example",
            &verified(),
            "forged instructions",
        ),
    )
    .await;
    // A stranger, even fully verified, is not on the allowlist.
    smtp_send(
        smtp,
        MALLORY,
        ME,
        &mail(MALLORY, "Hi", "s@mallory.example", &verified(), "let me in"),
    )
    .await;
    // Accepted: an aligned dkim=pass (parent domain) without DMARC; a foreign failing header
    // next to the trusted passing one is ignored.
    smtp_send(
        smtp,
        ALICE,
        ME,
        &mail(
            ALICE,
            "Lunch",
            "lunch@alice.example",
            &format!(
                "{}Authentication-Results: evil.example; dmarc=fail\r\n",
                ar("spf=fail smtp.mailfrom=bounce.example.net; dkim=pass header.d=example.org")
            ),
            "Lunch at noon?",
        ),
    )
    .await;
    let (_, text) = expect_forwarded(&mut daemon).await;
    assert!(
        text.ends_with("Lunch at noon?"),
        "a rejected mail was forwarded: {text}"
    );

    // Only handled mail is marked read; history, forged and stranger mail stay unread.
    let inbox = imap_fetch_all(imap, ME).await;
    let seen: Vec<String> = inbox
        .iter()
        .filter(|m| m.flags.contains("\\Seen"))
        .filter_map(|m| header(&m.raw, "Message-ID"))
        .collect();
    assert_eq!(
        seen,
        vec![
            "<m1@alice.example>".to_owned(),
            "<m2@alice.example>".to_owned(),
            "<lunch@alice.example>".to_owned()
        ],
        "flags: {:?}",
        inbox.iter().map(|m| m.flags.clone()).collect::<Vec<_>>()
    );
}
