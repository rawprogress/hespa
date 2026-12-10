//! `[voice]` wiring for the CLI and daemon: builds the shared transcriber from
//! `config.toml`, `hespa transcribe <file>`, and the `hespa doctor` voice report.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use hespa_proto::HespaConfig;
use hespa_voice::{SpeakStatus, Speaker, Transcriber, VoiceError, VoiceStatus};

use crate::config::resolve_secret_value;

/// Builds the transcriber for `cfg`: honors the deprecated `[telegram] whisper_cmd`,
/// resolves the endpoint API key (env var or `secret:` via `secret_cmd`) and looks for
/// ggml models in `<data_dir>/models/`.
pub fn build_transcriber(cfg: &HespaConfig, data_dir: &Path) -> Transcriber {
    let mut voice = cfg.voice.clone();
    hespa_voice::apply_legacy_whisper_cmd(
        &mut voice,
        cfg.telegram.as_ref().and_then(|t| t.whisper_cmd.as_deref()),
    );
    let api_key =
        voice.endpoint.api_key_env.as_deref().and_then(|name| {
            match resolve_secret_value(name, cfg.secret_cmd.as_deref()) {
                Ok(key) => key,
                Err(err) => {
                    tracing::warn!(error = %err, "could not resolve [voice.endpoint] api_key_env");
                    None
                }
            }
        });
    Transcriber::new(voice)
        .with_data_dir(data_dir)
        .with_api_key(api_key)
}

fn resolve_key(name: Option<&str>, secret_cmd: Option<&str>, what: &str) -> Option<String> {
    name.and_then(|n| match resolve_secret_value(n, secret_cmd) {
        Ok(key) => key,
        Err(err) => {
            tracing::warn!(error = %err, "could not resolve {what}");
            None
        }
    })
}

/// Builds the text-to-speech speaker for spoken chat replies (`[voice.speak]`). Long
/// replies are summarized with `[voice.speak.summary]`, else `[playbooks.llm]`.
pub fn build_speaker(cfg: &HespaConfig, data_dir: &Path) -> Speaker {
    let speak = &cfg.voice.speak;
    let secret_cmd = cfg.secret_cmd.as_deref();
    let mut speaker = Speaker::new(speak.clone())
        .with_ffmpeg_bin(cfg.voice.ffmpeg_bin.clone())
        .with_data_dir(data_dir)
        .with_api_key(resolve_key(
            speak.endpoint.api_key_env.as_deref(),
            secret_cmd,
            "[voice.speak.endpoint] api_key_env",
        ));
    if let Some(summary) = &speak.summary {
        speaker = speaker.with_summarizer(
            &summary.base_url,
            &summary.model,
            resolve_key(
                summary.api_key_env.as_deref(),
                secret_cmd,
                "[voice.speak.summary] api_key_env",
            ),
        );
    } else if let Some(llm) = &cfg.playbooks.llm {
        speaker = speaker.with_summarizer(
            &llm.base_url,
            &llm.model,
            resolve_key(
                llm.api_key_env.as_deref(),
                secret_cmd,
                "[playbooks.llm] api_key_env",
            ),
        );
    }
    speaker
}

/// `hespa speak <text> [-o file]`: synthesizes speech locally (tests the `[voice.speak]`
/// setup) and writes the audio file.
pub async fn run_speak(
    cfg: &HespaConfig,
    data_dir: &Path,
    text: &str,
    output: Option<&Path>,
    json: bool,
) -> Result<()> {
    let speaker = build_speaker(cfg, data_dir);
    let spoken = match speaker.speech_for_reply(text).await {
        Some(t) => t,
        None => bail!(
            "nothing to speak (empty after removing code, or a long reply with long_reply = \"text_only\")"
        ),
    };
    let audio = speaker
        .synthesize(&spoken)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let ext = audio
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("ogg")
        .to_owned();
    let dest: PathBuf = match output {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir()?.join(format!("hespa-speech.{ext}")),
    };
    tokio::fs::copy(&audio.path, &dest).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "file": dest.display().to_string(),
                "backend": audio.backend,
                "voice_note": audio.is_opus,
                "mime": audio.mime,
                "spoken_text": audio.text,
            }))?
        );
    } else {
        println!(
            "{} ({}, {})",
            dest.display(),
            audio.backend.label(),
            if audio.is_opus {
                "OGG/Opus voice note"
            } else {
                audio.mime
            }
        );
    }
    Ok(())
}

/// `hespa doctor` lines for spoken replies.
pub fn speak_doctor_lines(status: &SpeakStatus) -> Vec<String> {
    let mut lines = vec![format!("Spoken replies : {}", status.summary())];
    if !status.enabled {
        return lines;
    }
    for b in &status.backends {
        let mark = if b.ready { "ok " } else { "-- " };
        lines.push(format!("  {mark}{:<15} {}", b.kind.label(), b.detail));
    }
    lines.push(format!(
        "  long replies    over {} chars: {:?}; default for new chats: {}",
        status.max_chars,
        status.long_reply,
        if status.default_on {
            "on"
        } else {
            "off (`/voice on` per chat)"
        }
    ));
    lines
}

/// `hespa transcribe <file>`: runs locally (no daemon needed) and prints the transcript.
pub async fn run_transcribe(
    cfg: &HespaConfig,
    data_dir: &Path,
    file: &Path,
    json: bool,
) -> Result<()> {
    let path: PathBuf = if file.is_absolute() {
        file.to_path_buf()
    } else {
        std::env::current_dir()?.join(file)
    };
    if !path.is_file() {
        bail!("no such file: {}", file.display());
    }
    let transcriber = build_transcriber(cfg, data_dir);
    match transcriber.transcribe(&path).await {
        Ok(t) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "file": path.display().to_string(),
                        "text": t.text,
                        "backend": t.backend,
                    }))?
                );
            } else {
                println!("{}", t.text);
            }
            Ok(())
        }
        Err(VoiceError::Unavailable(msg)) => bail!("{msg}"),
        Err(err) => bail!("{err}"),
    }
}

/// One line per backend for `hespa doctor`.
pub fn doctor_lines(status: &VoiceStatus) -> Vec<String> {
    let mut lines = vec![format!("Voice          : {}", status.summary())];
    if !status.enabled {
        return lines;
    }
    for b in &status.backends {
        let mark = if b.ready { "ok " } else { "-- " };
        lines.push(format!("  {mark}{:<15} {}", b.kind.label(), b.detail));
    }
    lines.push(format!(
        "  {}ffmpeg          {}",
        if status.ffmpeg.is_some() {
            "ok "
        } else {
            "-- "
        },
        status
            .ffmpeg
            .as_deref()
            .unwrap_or("not found (needed to convert voice notes for whisper.cpp)")
    ));
    lines.push(format!(
        "  echo \"Heard: …\" {}",
        if status.echo_transcript { "on" } else { "off" }
    ));
    lines
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn legacy_whisper_cmd_and_doctor_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg: HespaConfig = toml::from_str(
            "[telegram]\nbot_token_env = \"TG\"\ndefault_bot = \"main\"\n\
             whisper_cmd = \"whisper-cli -m /nonexistent/ggml-base.bin\"\n",
        )
        .unwrap();
        let t = build_transcriber(&cfg, tmp.path()).with_search_path("");
        assert_eq!(
            t.config().model.as_deref(),
            Some("/nonexistent/ggml-base.bin")
        );
        let lines = doctor_lines(&t.status());
        assert!(lines[0].contains(": not available"), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("whisper.cpp")));
        assert!(lines.iter().any(|l| l.contains("HTTP endpoint")));
    }

    #[tokio::test]
    async fn transcribe_reports_missing_files_and_backends() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = HespaConfig::default();
        let err = run_transcribe(&cfg, tmp.path(), &tmp.path().join("nope.ogg"), false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no such file"));
    }
}
