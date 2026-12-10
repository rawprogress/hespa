#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hespa_proto::{LongReplyMode, SpeakBackend, SpeakConfig, SpeakEndpointConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::{SpeakKind, Speaker, excerpt, speech_text};

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

/// Fake `say`: logs argv, copies the `-f` text into the `-o` file.
fn fake_say(bin: &Path, log: &Path) {
    script(
        bin,
        "say",
        &format!(
            "echo \"$@\" >> '{}'\nout=''; in=''\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in -o) out=\"$2\";; -f) in=\"$2\";; esac\n  shift\ndone\ncat \"$in\" > \"$out\"",
            log.display()
        ),
    );
}

/// Fake `ffmpeg`: logs argv and writes an Ogg stub to its last argument.
fn fake_ffmpeg(bin: &Path, log: &Path) {
    script(
        bin,
        "ffmpeg",
        &format!(
            "echo \"ffmpeg $@\" >> '{}'\nfor last; do :; done\nprintf 'OggS-opus' > \"$last\"",
            log.display()
        ),
    );
}

#[tokio::test]
async fn say_backend_speaks_and_encodes_opus() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = tmp.path().join("calls.log");
    fake_say(&bin, &log);
    fake_ffmpeg(&bin, &log);

    let speaker = Speaker::new(SpeakConfig {
        voice: Some("Samantha".to_owned()),
        ..SpeakConfig::default()
    })
    .with_search_path(bin.as_os_str());
    let status = speaker.status();
    assert!(status.available(), "{status:?}");
    assert!(status.summary().contains("say"), "{}", status.summary());
    assert_eq!(status.backends.len(), 4);

    let audio = speaker.synthesize("Hello there.").await.unwrap();
    assert_eq!(audio.backend, SpeakKind::Say);
    assert!(audio.is_opus);
    assert_eq!(audio.mime, "audio/ogg");
    assert_eq!(fs::read(&audio.path).unwrap(), b"OggS-opus");
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("-v Samantha -o"), "{calls}");
    assert!(calls.contains("-c:a libopus"), "{calls}");
    let dir = audio.path.parent().unwrap().to_path_buf();
    drop(audio);
    assert!(!dir.exists(), "temp dir is removed with the audio");
}

#[tokio::test]
async fn without_ffmpeg_local_audio_is_sent_raw() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    fake_say(&bin, &tmp.path().join("log"));
    let speaker = Speaker::new(SpeakConfig {
        backend: SpeakBackend::Say,
        ..SpeakConfig::default()
    })
    .with_search_path(bin.as_os_str());
    let audio = speaker.synthesize("hi").await.unwrap();
    assert!(!audio.is_opus);
    assert_eq!(audio.mime, "audio/aiff");
    assert_eq!(audio.file_name(), "reply.aiff");
}

#[tokio::test]
async fn endpoint_backend_requests_opus_and_summaries_shorten_long_replies() {
    let tmp = tempfile::tempdir().unwrap();
    let (base_url, requests) = mock_server().await;
    let speaker = Speaker::new(SpeakConfig {
        endpoint: SpeakEndpointConfig {
            base_url: base_url.clone(),
            model: Some("tts-pro".to_owned()),
            voice: Some("nova".to_owned()),
            api_key_env: None,
        },
        max_chars: 100,
        long_reply: LongReplyMode::Summary,
        ..SpeakConfig::default()
    })
    .with_api_key(Some("sk-tts".to_owned()))
    .with_summarizer(&base_url, "small-llm", None)
    .with_search_path(tmp.path().as_os_str());

    let audio = speaker.synthesize("Deploy finished.").await.unwrap();
    assert_eq!(audio.backend, SpeakKind::Endpoint);
    assert!(audio.is_opus);

    let long = format!("{} The end.", "This sentence is filler text. ".repeat(10));
    let spoken = speaker.speech_for_reply(&long).await.unwrap();
    assert_eq!(spoken, "Short summary of the reply.");

    let reqs = requests.lock().unwrap().clone();
    let speech = reqs
        .iter()
        .find(|r| r.contains("/v1/audio/speech"))
        .unwrap();
    assert!(speech.contains("\"response_format\":\"opus\""), "{speech}");
    assert!(speech.contains("\"voice\":\"nova\"") && speech.contains("\"model\":\"tts-pro\""));
    assert!(
        speech
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-tts")
    );
    let chat = reqs
        .iter()
        .find(|r| r.contains("/v1/chat/completions"))
        .unwrap();
    assert!(chat.contains("small-llm") && chat.contains("At most 100 characters"));
}

#[tokio::test]
async fn long_reply_modes_and_nothing_available() {
    let tmp = tempfile::tempdir().unwrap();
    let long = "First sentence here. ".repeat(20);
    let excerpt_speaker = Speaker::new(SpeakConfig {
        max_chars: 100,
        ..SpeakConfig::default()
    })
    .with_search_path(tmp.path().as_os_str());
    let spoken = excerpt_speaker.speech_for_reply(&long).await.unwrap();
    assert!(
        spoken.chars().count() <= 100 && spoken.ends_with('.'),
        "{spoken}"
    );

    // Summary without a summarizer falls back to the excerpt.
    let summary = Speaker::new(SpeakConfig {
        max_chars: 100,
        long_reply: LongReplyMode::Summary,
        ..SpeakConfig::default()
    });
    assert_eq!(summary.speech_for_reply(&long).await.unwrap(), spoken);

    let text_only = Speaker::new(SpeakConfig {
        max_chars: 100,
        long_reply: LongReplyMode::TextOnly,
        ..SpeakConfig::default()
    });
    assert!(text_only.speech_for_reply(&long).await.is_none());
    assert_eq!(
        text_only.speech_for_reply("Short.").await.as_deref(),
        Some("Short.")
    );
    assert!(
        text_only
            .speech_for_reply("```\ncode only\n```")
            .await
            .is_none()
    );

    assert!(!excerpt_speaker.available());
    let err = excerpt_speaker
        .synthesize("hi")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("/v1/audio/speech") && err.contains("piper"),
        "{err}"
    );
}

#[test]
fn speech_text_strips_markdown_code_and_urls() {
    let md = "## Result\n**Tests pass.** See [the PR](https://example.com/pr/1) or https://x.y\n```rust\nfn main() {}\n```\n| a | b |\n- `cargo test` ok\n> note";
    assert_eq!(
        speech_text(md),
        "Result. Tests pass. See the PR or cargo test ok note"
    );
    assert_eq!(excerpt("One. Two three four", 12), "One.");
    assert_eq!(excerpt("alpha beta gamma delta", 12), "alpha beta…");
}

/// Answers `/audio/speech` with Ogg bytes and `/chat/completions` with a summary.
async fn mock_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut need: Option<usize> = None;
                loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if need.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        need = Some(pos + 4 + len);
                    }
                    if need.is_some_and(|n| buf.len() >= n) {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf).into_owned();
                let (ctype, body): (&str, Vec<u8>) = if req.contains("/audio/speech") {
                    ("audio/ogg", b"OggS-endpoint".to_vec())
                } else {
                    (
                        "application/json",
                        br#"{"choices":[{"message":{"content":"**Short** summary of the reply."}}]}"#.to_vec(),
                    )
                };
                seen.lock().unwrap().push(req);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
            });
        }
    });
    (format!("http://{addr}/v1"), requests)
}
