//! Custom transcription command (`[voice] command`, deprecated `[telegram] whisper_cmd`).
//!
//! Tokens are split on whitespace and run without a shell. `{input}` is replaced by the
//! audio path; without it the path is appended. The transcript is read from stdout, or —
//! for OpenAI's `whisper` CLI, which writes files — from the generated `.txt`.

use std::path::Path;
use std::process::Stdio;

use tokio::process::Command;

use crate::proc::output_with_busy_retry;

pub(crate) async fn run(cmd: &str, input: &Path) -> Result<String, String> {
    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    let Some((program, rest)) = tokens.split_first() else {
        return Err("command is empty".to_owned());
    };
    let input_str = input.to_string_lossy();
    let mut args: Vec<String> = Vec::with_capacity(rest.len() + 1);
    let mut had_placeholder = false;
    for tok in rest {
        if tok.contains("{input}") {
            had_placeholder = true;
            args.push(tok.replace("{input}", &input_str));
        } else {
            args.push((*tok).to_owned());
        }
    }
    if !had_placeholder {
        args.push(input_str.into_owned());
    }

    // OpenAI's `whisper` writes `<stem>.txt` instead of printing plain text.
    let is_openai_whisper = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "whisper");
    let has_output_flags = args
        .iter()
        .any(|a| a == "--output_dir" || a == "-o" || a == "--output_format");
    let out_dir = if is_openai_whisper && !has_output_flags {
        let dir = tempfile::Builder::new()
            .prefix("hespa-voice-")
            .tempdir()
            .map_err(|e| format!("temp dir: {e}"))?;
        args.extend([
            "--output_format".to_owned(),
            "txt".to_owned(),
            "--output_dir".to_owned(),
            dir.path().to_string_lossy().into_owned(),
        ]);
        Some(dir)
    } else {
        None
    };

    let output = output_with_busy_retry(
        Command::new(program)
            .args(&args)
            .stdin(Stdio::null())
            .kill_on_drop(true),
    )
    .await
    .map_err(|e| format!("failed to run `{program}`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "`{program}` exited with {}: {}",
            output.status,
            crate::local::tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    if let Some(dir) = &out_dir
        && let Some(text) = crate::local::read_first_txt(dir.path()).await
    {
        return Ok(text);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
