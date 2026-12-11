#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hespa_proto::{VoiceBackend, VoiceConfig, VoiceEndpointConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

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

/// Fake `ffmpeg`: writes a stub WAV to its last argument and logs its argv.
fn fake_ffmpeg(bin: &Path, log: &Path) {
    script(
        bin,
        "ffmpeg",
        &format!(
            "echo \"$@\" >> '{}'\nfor last; do :; done\nprintf 'RIFFfakeWAVE' > \"$last\"",
            log.display()
        ),
    );
}

/// Fake `whisper-cli`: logs argv and writes `<-of>.txt` with a timestamped segment.
fn fake_whisper_cli(bin: &Path, log: &Path, text: &str) {
    script(
        bin,
        "whisper-cli",
        &format!(
            "echo \"$@\" >> '{}'\nof=''\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = '-of' ]; then of=\"$2\"; fi\n  shift\ndone\nprintf '[00:00:00.000 --> 00:00:02.000]  {text}\\n[BLANK_AUDIO]\\n' > \"$of.txt\"",
            log.display()
        ),
    );
}

struct Env {
    _tmp: tempfile::TempDir,
    bin: PathBuf,
    data: PathBuf,
    audio: PathBuf,
    log: PathBuf,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    let data = tmp.path().join("data");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(data.join("models")).unwrap();
    let audio = tmp.path().join("voice note.ogg");
    fs::write(&audio, b"OggS fake opus").unwrap();
    let log = tmp.path().join("calls.log");
    Env {
        bin,
        data,
        audio,
        log,
        _tmp: tmp,
    }
}

fn transcriber(e: &Env, cfg: VoiceConfig) -> Transcriber {
    Transcriber::new(cfg)
        .with_data_dir(&e.data)
        .with_search_path(e.bin.as_os_str())
}

#[tokio::test]
async fn whisper_cpp_converts_with_ffmpeg_detects_language_and_strips_timestamps() {
    let e = env();
    fake_ffmpeg(&e.bin, &e.log);
    fake_whisper_cli(&e.bin, &e.log, "Hello from the train.");
    fs::write(e.data.join("models").join("ggml-base.bin"), b"model").unwrap();

    let t = transcriber(&e, VoiceConfig::default());
    let status = t.status();
    assert!(status.available());
    assert!(
        status.summary().contains("whisper.cpp"),
        "{}",
        status.summary()
    );
    let out = t.transcribe(&e.audio).await.unwrap();
    assert_eq!(out.text, "Hello from the train.");
    assert_eq!(out.backend, BackendKind::WhisperCpp);

    let calls = fs::read_to_string(&e.log).unwrap();
    let mut lines = calls.lines();
    let ff = lines.next().unwrap();
    assert!(ff.contains("-ar 16000 -ac 1 -c:a pcm_s16le"), "{ff}");
    assert!(ff.contains("voice note.ogg"));
    let wc = lines.next().unwrap();
    assert!(wc.contains("ggml-base.bin"), "{wc}");
    assert!(wc.contains("-l auto -nt -np -otxt -of"), "{wc}");
    assert!(wc.contains("input-16k.wav"), "{wc}");
}

#[tokio::test]
async fn whisper_cpp_without_ffmpeg_needs_wav_and_falls_back_to_the_endpoint() {
    let e = env();
    fake_whisper_cli(&e.bin, &e.log, "unused");
    fs::write(e.data.join("models").join("ggml-tiny.bin"), b"model").unwrap();
    let (base_url, requests) = mock_endpoint(200, r#"{"text":"  from the endpoint "}"#).await;
    let cfg = VoiceConfig {
        language: "de".to_owned(),
        endpoint: VoiceEndpointConfig {
            base_url,
            model: Some("whisper-large-v3".to_owned()),
            api_key_env: None,
        },
        ..VoiceConfig::default()
    };
    let t = transcriber(&e, cfg).with_api_key(Some("sk-test".to_owned()));
    let out = t.transcribe(&e.audio).await.unwrap();
    assert_eq!(out.text, "from the endpoint");
    assert_eq!(out.backend, BackendKind::Endpoint);

    let req = String::from_utf8_lossy(&requests.lock().unwrap()[0]).into_owned();
    assert!(req.starts_with("POST /v1/audio/transcriptions "), "{req}");
    assert!(
        req.contains("authorization: Bearer sk-test")
            || req.contains("Authorization: Bearer sk-test")
    );
    assert!(req.contains("name=\"model\"\r\n\r\nwhisper-large-v3"));
    assert!(req.contains("name=\"language\"\r\n\r\nde"));
    assert!(req.contains("filename=\"voice note.ogg\"\r\nContent-Type: audio/ogg"));
    assert!(req.contains("OggS fake opus"));

    // A WAV input works without ffmpeg.
    let wav = e.data.join("clip.wav");
    fs::write(&wav, b"RIFF").unwrap();
    let local_only = transcriber(
        &e,
        VoiceConfig {
            backend: VoiceBackend::Local,
            ..VoiceConfig::default()
        },
    );
    // Not reported ready: chat voice notes (OGG, WebM) would fail without ffmpeg.
    let status = local_only.status();
    assert!(!status.available(), "{status:?}");
    assert!(
        status
            .backends
            .iter()
            .any(|b| b.kind == BackendKind::WhisperCpp && b.detail.contains("ffmpeg not found")),
        "{status:?}"
    );
    assert_eq!(local_only.transcribe(&wav).await.unwrap().text, "unused");
    let err = local_only
        .transcribe(&e.audio)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("ffmpeg is required"), "{err}");
}

#[tokio::test]
async fn nothing_installed_gives_a_clear_message_and_off_disables() {
    let e = env();
    let t = transcriber(&e, VoiceConfig::default());
    let status = t.status();
    assert!(!status.available());
    assert_eq!(status.backends.len(), 3, "{status:?}");
    let err = t.transcribe(&e.audio).await.unwrap_err();
    assert!(matches!(err, VoiceError::Unavailable(_)));
    let msg = err.to_string();
    assert!(
        msg.contains("whisper-cli") && msg.contains("[voice.endpoint] base_url"),
        "{msg}"
    );
    assert!(msg.contains(&e.data.join("models").display().to_string()));

    let off = transcriber(
        &e,
        VoiceConfig {
            backend: VoiceBackend::Off,
            ..VoiceConfig::default()
        },
    );
    assert!(!off.status().enabled);
    assert!(matches!(
        off.transcribe(&e.audio).await,
        Err(VoiceError::Disabled)
    ));
}

#[tokio::test]
async fn http_backend_ignores_local_tools_and_reports_errors() {
    let e = env();
    fake_ffmpeg(&e.bin, &e.log);
    fake_whisper_cli(&e.bin, &e.log, "local");
    fs::write(e.data.join("models").join("ggml-base.bin"), b"model").unwrap();
    let (base_url, _) = mock_endpoint(401, r#"{"error":"bad key"}"#).await;
    let t = transcriber(
        &e,
        VoiceConfig {
            backend: VoiceBackend::Http,
            endpoint: VoiceEndpointConfig {
                base_url,
                ..VoiceEndpointConfig::default()
            },
            ..VoiceConfig::default()
        },
    );
    let status = t.status();
    assert_eq!(status.backends.len(), 1);
    assert!(status.backends[0].detail.contains("model whisper-1"));
    let err = t.transcribe(&e.audio).await.unwrap_err().to_string();
    assert!(err.contains("HTTP 401") && err.contains("bad key"), "{err}");
    assert!(!e.log.exists(), "local tools must not run");
}

#[tokio::test]
async fn custom_command_runs_first_with_input_placeholder() {
    let e = env();
    let cmd = script(&e.bin, "my-stt", "echo \"transcribed $2\"");
    let t = transcriber(
        &e,
        VoiceConfig {
            command: Some(format!("{} --file {{input}}", cmd.display())),
            ..VoiceConfig::default()
        },
    );
    let out = t.transcribe(&e.audio).await.unwrap();
    assert_eq!(out.backend, BackendKind::Command);
    // `{input}` is substituted after splitting, so a path with spaces stays one argument.
    assert!(out.text.starts_with("transcribed "));
    assert!(out.text.ends_with("voice note.ogg"), "{}", out.text);
}

#[tokio::test]
async fn failing_backends_are_all_reported() {
    let e = env();
    let cmd = script(&e.bin, "broken-stt", "echo boom >&2; exit 3");
    script(&e.bin, "whisper", "exit 1");
    let t = transcriber(
        &e,
        VoiceConfig {
            command: Some(cmd.display().to_string()),
            ..VoiceConfig::default()
        },
    );
    let err = t.transcribe(&e.audio).await.unwrap_err().to_string();
    assert!(
        err.contains("custom command") && err.contains("boom"),
        "{err}"
    );
    assert!(err.contains("openai-whisper"), "{err}");
}

#[test]
fn helpers_detect_audio_clean_transcripts_and_shorten_echoes() {
    assert!(is_audio("/tmp/a.OGG", None));
    assert!(is_audio("/tmp/blob", Some("audio/ogg; codecs=opus")));
    assert!(!is_audio("/tmp/a.mp4", Some("video/mp4")));
    assert!(!is_audio("/tmp/a.png", None));
    assert_eq!(
        clean_transcript("[00:00:00.000 --> 00:00:01.000]   one\n\n[BLANK_AUDIO]\n two \n"),
        "one two"
    );
    assert_eq!(heard_line("  hi  "), "Heard: hi");
    let long = "x".repeat(700);
    let echo = heard_line(&long);
    assert!(echo.ends_with('…') && echo.chars().count() < 620);
}

#[test]
fn shared_transcriber_can_be_installed() {
    install(Transcriber::new(VoiceConfig {
        echo_transcript: false,
        ..VoiceConfig::default()
    }));
    assert!(!shared().echo_transcript());
    install(Transcriber::default());
    assert!(shared().echo_transcript());
}

/// Minimal HTTP server answering every request with `status` and `body`; records requests.
async fn mock_endpoint(status: u16, body: &'static str) -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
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
                seen.lock().unwrap().push(buf);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(reply.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}/v1/"), requests)
}

#[test]
fn legacy_whisper_cmd_maps_whisper_cpp_to_the_native_backend() {
    let mut cfg = VoiceConfig::default();
    apply_legacy_whisper_cmd(&mut cfg, Some("whisper-cli -m /models/ggml-base.bin -l de"));
    assert_eq!(cfg.whisper_bin.as_deref(), Some("whisper-cli"));
    assert_eq!(cfg.model.as_deref(), Some("/models/ggml-base.bin"));
    assert!(cfg.command.is_none());

    let mut cfg = VoiceConfig::default();
    apply_legacy_whisper_cmd(&mut cfg, Some("whisper --model small"));
    assert_eq!(cfg.command.as_deref(), Some("whisper --model small"));

    let mut cfg = VoiceConfig {
        command: Some("my-stt".to_owned()),
        ..VoiceConfig::default()
    };
    apply_legacy_whisper_cmd(&mut cfg, Some("whisper-cli -m x.bin"));
    assert_eq!(cfg.command.as_deref(), Some("my-stt"));
    assert!(cfg.model.is_none());
}
