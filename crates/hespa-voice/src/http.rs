//! OpenAI-compatible `POST <base_url>/audio/transcriptions` (multipart/form-data).
//! Works with OpenAI, Groq, LocalAI, faster-whisper-server / speaches, whisper.cpp's
//! `whisper-server --inference-path /v1/audio/transcriptions`, vLLM and similar servers.

use std::path::Path;

use crate::MAX_HTTP_UPLOAD_BYTES;

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("ogg" | "oga") => "audio/ogg",
        Some("opus") => "audio/opus",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("flac") => "audio/flac",
        Some("aac") => "audio/aac",
        Some("webm" | "weba") => "audio/webm",
        _ => "application/octet-stream",
    }
}

/// Escapes a value for a `Content-Disposition` quoted string.
fn quoted(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '"' { '\'' } else { c })
        .collect()
}

fn text_field(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        )
        .as_bytes(),
    );
}

pub(crate) async fn transcribe(
    client: &reqwest::Client,
    url: &str,
    model: &str,
    api_key: Option<&str>,
    language: &str,
    input: &Path,
) -> Result<String, String> {
    let size = tokio::fs::metadata(input)
        .await
        .map_err(|e| format!("cannot read {}: {e}", input.display()))?
        .len();
    if size > MAX_HTTP_UPLOAD_BYTES {
        return Err(format!(
            "file is {} MiB; endpoints accept at most {} MiB",
            size / (1024 * 1024),
            MAX_HTTP_UPLOAD_BYTES / (1024 * 1024)
        ));
    }
    let bytes = tokio::fs::read(input)
        .await
        .map_err(|e| format!("cannot read {}: {e}", input.display()))?;
    let filename = input
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio.ogg");
    let boundary = format!("hespa-{}", uuid::Uuid::new_v4().simple());
    let mut body: Vec<u8> = Vec::with_capacity(bytes.len() + 1024);
    text_field(&mut body, &boundary, "model", model);
    text_field(&mut body, &boundary, "response_format", "json");
    let lang = language.trim();
    if !lang.is_empty() && !lang.eq_ignore_ascii_case("auto") {
        text_field(&mut body, &boundary, "language", lang);
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            quoted(filename),
            mime_for(input)
        )
        .as_bytes(),
    );
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let mut req = client
        .post(url)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("request to {url} failed: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("reading response from {url} failed: {e}"))?;
    if !status.is_success() {
        let detail: String = text.chars().take(300).collect();
        return Err(format!("{url} returned HTTP {status}: {}", detail.trim()));
    }
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(json) => json
            .get("text")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("{url} returned JSON without a `text` field")),
        // Some servers answer `response_format=json` with plain text anyway.
        Err(_) => Ok(text),
    }
}
