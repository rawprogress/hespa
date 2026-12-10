//! Local backends: whisper.cpp (`whisper-cli`) and OpenAI's Python `whisper`.

use std::path::Path;
use std::process::Stdio;

use tokio::process::Command;

use crate::proc::output_with_busy_retry;

/// Converts `input` to 16 kHz mono 16-bit WAV, which whisper.cpp requires.
pub(crate) async fn to_wav16k(ffmpeg: &Path, input: &Path, out: &Path) -> Result<(), String> {
    let output = output_with_busy_retry(
        Command::new(ffmpeg)
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(input)
            .args(["-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
            .arg(out)
            .stdin(Stdio::null())
            .kill_on_drop(true),
    )
    .await
    .map_err(|e| format!("failed to run ffmpeg: {e}"))?;
    if !output.status.success() || !out.is_file() {
        return Err(format!(
            "ffmpeg could not convert the audio: {}",
            tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    Ok(())
}

fn is_wav(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
}

/// whisper.cpp: `whisper-cli -m <model> -f <wav> -l <lang> -nt -np -otxt -of <tmp>/transcript`.
pub(crate) async fn whisper_cpp(
    bin: &Path,
    model: &Path,
    ffmpeg: Option<&Path>,
    language: &str,
    input: &Path,
) -> Result<String, String> {
    let tmp = tempfile::Builder::new()
        .prefix("hespa-voice-")
        .tempdir()
        .map_err(|e| format!("temp dir: {e}"))?;
    let wav = match ffmpeg {
        Some(ff) => {
            let wav = tmp.path().join("input-16k.wav");
            to_wav16k(ff, input, &wav).await?;
            wav
        }
        None if is_wav(input) => input.to_path_buf(),
        None => {
            return Err(format!(
                "ffmpeg is required to convert .{} audio to WAV for whisper.cpp (install ffmpeg)",
                input
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("audio")
            ));
        }
    };
    let out_base = tmp.path().join("transcript");
    let lang = if language.trim().is_empty() {
        "auto"
    } else {
        language.trim()
    };
    let output = output_with_busy_retry(
        Command::new(bin)
            .arg("-m")
            .arg(model)
            .arg("-f")
            .arg(&wav)
            .args(["-l", lang, "-nt", "-np", "-otxt", "-of"])
            .arg(&out_base)
            .stdin(Stdio::null())
            .kill_on_drop(true),
    )
    .await
    .map_err(|e| format!("failed to run {}: {e}", bin.display()))?;
    if !output.status.success() {
        return Err(format!(
            "whisper-cli exited with {}: {}",
            output.status,
            tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    let txt = out_base.with_extension("txt");
    match tokio::fs::read_to_string(&txt).await {
        Ok(text) if !text.trim().is_empty() => Ok(text),
        _ => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
    }
}

/// OpenAI's Python CLI: `whisper <input> --output_format txt --output_dir <tmp>`.
pub(crate) async fn openai_whisper(
    bin: &Path,
    language: &str,
    input: &Path,
) -> Result<String, String> {
    let tmp = tempfile::Builder::new()
        .prefix("hespa-voice-")
        .tempdir()
        .map_err(|e| format!("temp dir: {e}"))?;
    let mut cmd = Command::new(bin);
    cmd.arg(input)
        .args(["--output_format", "txt", "--output_dir"])
        .arg(tmp.path());
    let lang = language.trim();
    if !lang.is_empty() && !lang.eq_ignore_ascii_case("auto") {
        cmd.args(["--language", lang]);
    }
    let output = output_with_busy_retry(cmd.stdin(Stdio::null()).kill_on_drop(true))
        .await
        .map_err(|e| format!("failed to run {}: {e}", bin.display()))?;
    if !output.status.success() {
        return Err(format!(
            "whisper exited with {}: {}",
            output.status,
            tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    read_first_txt(tmp.path()).await.map_or_else(
        || Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
        Ok,
    )
}

pub(crate) async fn read_first_txt(dir: &Path) -> Option<String> {
    let mut entries = tokio::fs::read_dir(dir).await.ok()?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
            && let Ok(text) = tokio::fs::read_to_string(&path).await
            && !text.trim().is_empty()
        {
            return Some(text);
        }
    }
    None
}

/// Last few lines of a tool's stderr.
pub(crate) fn tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(3);
    let joined = lines[start..].join(" | ");
    if joined.chars().count() > 400 {
        joined.chars().take(400).collect::<String>() + "…"
    } else if joined.is_empty() {
        "no error output".to_owned()
    } else {
        joined
    }
}
