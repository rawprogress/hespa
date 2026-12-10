//! `[voice]` wiring for the CLI and daemon: builds the shared transcriber from
//! `config.toml`, `hespa transcribe <file>`, and the `hespa doctor` voice report.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use hespa_proto::HespaConfig;
use hespa_voice::{Transcriber, VoiceError, VoiceStatus};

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
