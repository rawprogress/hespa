//! Text-to-speech for spoken chat replies (`/voice on`).
//!
//! Backends, in the order `backend = "auto"` tries them (a failing one falls through):
//! 1. an OpenAI-compatible `POST <base_url>/audio/speech` endpoint (asks for Opus),
//! 2. Piper (`piper --model <voice.onnx>`),
//! 3. macOS `say`,
//! 4. `espeak-ng` / `espeak`.
//!
//! Local output is converted with `ffmpeg` to OGG/Opus, which Telegram shows as a voice
//! note; without ffmpeg (or without libopus) the original WAV/AIFF is returned and sent as
//! an audio file.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use hespa_proto::{LongReplyMode, SpeakBackend, SpeakConfig};
use serde::Serialize;
use tokio::process::Command;

use crate::{VoiceError, expand_home, find_in_path, local::tail};

/// Environment variable naming a Piper voice model.
pub const PIPER_MODEL_ENV: &str = "HESPA_PIPER_MODEL";
/// Longest text sent to a synthesizer in one go.
const MAX_SPEECH_CHARS: usize = 4000;
const SPEAK_TIMEOUT: Duration = Duration::from_secs(120);

/// One text-to-speech backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakKind {
    Endpoint,
    Piper,
    Say,
    Espeak,
}

impl SpeakKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Endpoint => "HTTP endpoint",
            Self::Piper => "piper",
            Self::Say => "say (macOS)",
            Self::Espeak => "espeak",
        }
    }
}

/// Readiness of one TTS backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpeakBackendStatus {
    pub kind: SpeakKind,
    pub ready: bool,
    pub detail: String,
}

/// Overall TTS status (`hespa doctor`, `/voice status`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpeakStatus {
    pub enabled: bool,
    pub backends: Vec<SpeakBackendStatus>,
    /// `ffmpeg` path (needed for Telegram voice notes from local backends).
    pub ffmpeg: Option<String>,
    pub max_chars: usize,
    pub long_reply: LongReplyMode,
    pub default_on: bool,
}

impl SpeakStatus {
    pub fn available(&self) -> bool {
        self.enabled && self.backends.iter().any(|b| b.ready)
    }

    pub fn summary(&self) -> String {
        if !self.enabled {
            return "off ([voice.speak] backend = \"off\")".to_owned();
        }
        match self.backends.iter().find(|b| b.ready) {
            Some(b) => format!("ready ({}: {})", b.kind.label(), b.detail),
            None => "not available — see `hespa doctor`".to_owned(),
        }
    }
}

/// Synthesized speech. The file lives in a temp dir that is removed on drop.
#[derive(Debug)]
pub struct SpokenAudio {
    pub path: PathBuf,
    pub mime: &'static str,
    /// OGG/Opus: Telegram can show it as a voice note.
    pub is_opus: bool,
    pub backend: SpeakKind,
    /// The text that was spoken.
    pub text: String,
    _dir: tempfile::TempDir,
}

impl SpokenAudio {
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("reply.ogg")
            .to_owned()
    }
}

#[derive(Debug, Clone)]
enum SpeakPlan {
    Endpoint(String),
    Piper { bin: PathBuf, model: PathBuf },
    Say(PathBuf),
    Espeak(PathBuf),
}

impl SpeakPlan {
    const fn kind(&self) -> SpeakKind {
        match self {
            Self::Endpoint(_) => SpeakKind::Endpoint,
            Self::Piper { .. } => SpeakKind::Piper,
            Self::Say(_) => SpeakKind::Say,
            Self::Espeak(_) => SpeakKind::Espeak,
        }
    }
}

/// OpenAI-compatible chat endpoint used to summarize long replies.
#[derive(Debug, Clone)]
struct Summarizer {
    url: String,
    model: String,
    api_key: Option<String>,
}

/// Speaks chat replies with the backends `[voice.speak]` allows.
#[derive(Debug, Clone)]
pub struct Speaker {
    cfg: SpeakConfig,
    ffmpeg_bin: Option<String>,
    data_dir: Option<PathBuf>,
    api_key: Option<String>,
    summarizer: Option<Summarizer>,
    search_path: Option<OsString>,
    http: reqwest::Client,
}

impl Default for Speaker {
    fn default() -> Self {
        Self::new(SpeakConfig::default())
    }
}

impl Speaker {
    pub fn new(cfg: SpeakConfig) -> Self {
        Self {
            cfg,
            ffmpeg_bin: None,
            data_dir: None,
            api_key: None,
            summarizer: None,
            search_path: None,
            http: reqwest::Client::new(),
        }
    }

    /// `ffmpeg` binary from `[voice] ffmpeg_bin`.
    #[must_use]
    pub fn with_ffmpeg_bin(mut self, bin: Option<String>) -> Self {
        self.ffmpeg_bin = bin.filter(|b| !b.trim().is_empty());
        self
    }

    /// Looks for Piper voices (`*.onnx`) in `<data_dir>/models/`.
    #[must_use]
    pub fn with_data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(dir.into());
        self
    }

    /// API key for the speech endpoint.
    #[must_use]
    pub fn with_api_key(mut self, key: Option<String>) -> Self {
        self.api_key = key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty());
        self
    }

    /// Chat endpoint (`base_url` ending in `/v1`) for `long_reply = "summary"`.
    #[must_use]
    pub fn with_summarizer(mut self, base_url: &str, model: &str, api_key: Option<String>) -> Self {
        let base = base_url.trim().trim_end_matches('/');
        if !base.is_empty() && !model.trim().is_empty() {
            self.summarizer = Some(Summarizer {
                url: format!("{base}/chat/completions"),
                model: model.trim().to_owned(),
                api_key: api_key.filter(|k| !k.trim().is_empty()),
            });
        }
        self
    }

    /// Uses `path` instead of the process `PATH` to find binaries.
    #[must_use]
    pub fn with_search_path(mut self, path: impl Into<OsString>) -> Self {
        self.search_path = Some(path.into());
        self
    }

    pub const fn config(&self) -> &SpeakConfig {
        &self.cfg
    }

    /// Whether chats without a `/voice` choice get spoken replies.
    pub const fn default_on(&self) -> bool {
        self.cfg.default_on
    }

    fn find_bin(&self, name: &str) -> Option<PathBuf> {
        find_in_path(name, self.search_path.as_deref())
    }

    fn ffmpeg(&self) -> Option<PathBuf> {
        self.find_bin(self.ffmpeg_bin.as_deref().unwrap_or("ffmpeg"))
    }

    fn endpoint_url(&self) -> Option<String> {
        let base = self.cfg.endpoint.base_url.trim().trim_end_matches('/');
        (!base.is_empty()).then(|| format!("{base}/audio/speech"))
    }

    fn piper_model(&self) -> Option<PathBuf> {
        let configured = self
            .cfg
            .piper_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var(PIPER_MODEL_ENV)
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            });
        if let Some(raw) = configured {
            return Some(expand_home(&raw));
        }
        let dir = self.data_dir.as_ref()?.join("models");
        let mut models: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "onnx"))
            .collect();
        models.sort();
        models.into_iter().next()
    }

    fn allows(&self, kind: SpeakKind) -> bool {
        match self.cfg.backend {
            SpeakBackend::Off => false,
            SpeakBackend::Auto => true,
            SpeakBackend::Endpoint => kind == SpeakKind::Endpoint,
            SpeakBackend::Piper => kind == SpeakKind::Piper,
            SpeakBackend::Say => kind == SpeakKind::Say,
            SpeakBackend::Espeak => kind == SpeakKind::Espeak,
        }
    }

    fn resolve(&self) -> (Vec<SpeakBackendStatus>, Vec<SpeakPlan>) {
        let mut statuses = Vec::new();
        let mut plans = Vec::new();
        if self.allows(SpeakKind::Endpoint) {
            let url = self.endpoint_url();
            statuses.push(SpeakBackendStatus {
                kind: SpeakKind::Endpoint,
                ready: url.is_some(),
                detail: url.as_ref().map_or_else(
                    || "not configured ([voice.speak.endpoint] base_url)".to_owned(),
                    |u| {
                        format!(
                            "{u} (model {}, voice {})",
                            self.endpoint_model(),
                            self.endpoint_voice()
                        )
                    },
                ),
            });
            if let Some(u) = url {
                plans.push(SpeakPlan::Endpoint(u));
            }
        }
        if self.allows(SpeakKind::Piper) {
            let bin = self.find_bin("piper");
            let model = self.piper_model().filter(|m| m.is_file());
            let detail = match (&bin, &model) {
                (None, _) => "piper not found on PATH".to_owned(),
                (Some(_), None) => format!(
                    "no voice model: set [voice.speak] piper_model or ${PIPER_MODEL_ENV}, or put *.onnx into <data_dir>/models/"
                ),
                (Some(_), Some(m)) => format!(
                    "piper with {}",
                    m.file_name().and_then(|n| n.to_str()).unwrap_or("model")
                ),
            };
            let ready = bin.is_some() && model.is_some();
            statuses.push(SpeakBackendStatus {
                kind: SpeakKind::Piper,
                ready,
                detail,
            });
            if let (Some(bin), Some(model)) = (bin, model) {
                plans.push(SpeakPlan::Piper { bin, model });
            }
        }
        if self.allows(SpeakKind::Say) {
            let bin = self.find_bin("say");
            statuses.push(SpeakBackendStatus {
                kind: SpeakKind::Say,
                ready: bin.is_some(),
                detail: if bin.is_some() {
                    "say on PATH".to_owned()
                } else {
                    "say not found (macOS only)".to_owned()
                },
            });
            if let Some(b) = bin {
                plans.push(SpeakPlan::Say(b));
            }
        }
        if self.allows(SpeakKind::Espeak) {
            let bin = self
                .find_bin("espeak-ng")
                .or_else(|| self.find_bin("espeak"));
            statuses.push(SpeakBackendStatus {
                kind: SpeakKind::Espeak,
                ready: bin.is_some(),
                detail: bin.as_ref().map_or_else(
                    || "espeak-ng / espeak not found on PATH".to_owned(),
                    |b| {
                        format!(
                            "{} on PATH",
                            b.file_name().and_then(|n| n.to_str()).unwrap_or("espeak")
                        )
                    },
                ),
            });
            if let Some(b) = bin {
                plans.push(SpeakPlan::Espeak(b));
            }
        }
        (statuses, plans)
    }

    fn endpoint_model(&self) -> String {
        non_empty(self.cfg.endpoint.model.as_deref())
            .unwrap_or("tts-1")
            .to_owned()
    }

    fn endpoint_voice(&self) -> String {
        non_empty(self.cfg.endpoint.voice.as_deref())
            .unwrap_or("alloy")
            .to_owned()
    }

    pub fn status(&self) -> SpeakStatus {
        let enabled = self.cfg.backend != SpeakBackend::Off;
        let backends = if enabled {
            self.resolve().0
        } else {
            Vec::new()
        };
        SpeakStatus {
            enabled,
            backends,
            ffmpeg: self.ffmpeg().map(|p| p.display().to_string()),
            max_chars: self.cfg.max_chars,
            long_reply: self.cfg.long_reply,
            default_on: self.cfg.default_on,
        }
    }

    pub fn available(&self) -> bool {
        self.status().available()
    }

    /// Message shown when `/voice on` is used without a backend.
    pub fn unavailable_message(&self) -> String {
        "Spoken replies need a text-to-speech backend: set `[voice.speak.endpoint] base_url` \
         to an OpenAI-compatible /v1/audio/speech server, or install `piper` (with a voice \
         model), `espeak-ng`, or use macOS `say`. `ffmpeg` turns the audio into voice notes. \
         `hespa doctor` shows what is missing."
            .to_owned()
    }

    /// What to speak for an agent reply (Markdown): the whole reply when it is short,
    /// otherwise an excerpt or summary per `long_reply`. `None` when nothing should be
    /// spoken (empty after removing code, or `text_only` for a long reply).
    pub async fn speech_for_reply(&self, markdown: &str) -> Option<String> {
        let text = speech_text(markdown);
        if text.is_empty() {
            return None;
        }
        let max = self.cfg.max_chars.max(80);
        if text.chars().count() <= max {
            return Some(text);
        }
        match self.cfg.long_reply {
            LongReplyMode::TextOnly => None,
            LongReplyMode::Excerpt => Some(excerpt(&text, max)),
            LongReplyMode::Summary => match self.summarize(&text, max).await {
                Some(summary) => Some(excerpt(&summary, max)),
                None => Some(excerpt(&text, max)),
            },
        }
    }

    async fn summarize(&self, text: &str, max: usize) -> Option<String> {
        let s = self.summarizer.as_ref()?;
        let body = serde_json::json!({
            "model": s.model,
            "temperature": 0.2,
            "messages": [
                {
                    "role": "system",
                    "content": format!(
                        "Summarize the following assistant reply so it can be read aloud. \
                         At most {max} characters, plain spoken sentences, no Markdown, no \
                         lists, no code, same language as the reply."
                    ),
                },
                { "role": "user", "content": text.chars().take(12_000).collect::<String>() },
            ],
        });
        let mut req = self
            .http
            .post(&s.url)
            .json(&body)
            .timeout(Duration::from_secs(60));
        if let Some(key) = &s.api_key {
            req = req.bearer_auth(key);
        }
        let resp = match req.send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                tracing::warn!(status = %r.status(), "speech summary request failed");
                return None;
            }
            Err(err) => {
                tracing::warn!(error = %err, "speech summary request failed");
                return None;
            }
        };
        let json: serde_json::Value = resp.json().await.ok()?;
        let content = json
            .pointer("/choices/0/message/content")
            .and_then(serde_json::Value::as_str)?;
        let cleaned = speech_text(content);
        (!cleaned.is_empty()).then_some(cleaned)
    }

    /// Synthesizes `text` (already prepared for speech), trying each ready backend.
    pub async fn synthesize(&self, text: &str) -> Result<SpokenAudio, VoiceError> {
        if self.cfg.backend == SpeakBackend::Off {
            return Err(VoiceError::Unavailable(
                "spoken replies are turned off (`[voice.speak] backend = \"off\"`)".to_owned(),
            ));
        }
        let text: String = text.trim().chars().take(MAX_SPEECH_CHARS).collect();
        if text.is_empty() {
            return Err(VoiceError::Failed("nothing to speak".to_owned()));
        }
        let (_, plans) = self.resolve();
        if plans.is_empty() {
            return Err(VoiceError::Unavailable(self.unavailable_message()));
        }
        let mut errors = Vec::new();
        for plan in plans {
            let kind = plan.kind();
            match tokio::time::timeout(SPEAK_TIMEOUT, self.run(&plan, &text)).await {
                Ok(Ok(audio)) => return Ok(audio),
                Ok(Err(err)) => {
                    tracing::warn!(backend = kind.label(), error = %err, "speech backend failed");
                    errors.push(format!("{}: {err}", kind.label()));
                }
                Err(_) => errors.push(format!(
                    "{}: timed out after {}s",
                    kind.label(),
                    SPEAK_TIMEOUT.as_secs()
                )),
            }
        }
        Err(VoiceError::Failed(errors.join("; ")))
    }

    async fn run(&self, plan: &SpeakPlan, text: &str) -> Result<SpokenAudio, String> {
        let dir = tempfile::Builder::new()
            .prefix("hespa-speak-")
            .tempdir()
            .map_err(|e| format!("temp dir: {e}"))?;
        let kind = plan.kind();
        let raw = match plan {
            SpeakPlan::Endpoint(url) => {
                let out = dir.path().join("reply.ogg");
                self.endpoint_speech(url, text, &out).await?;
                // Asked for Opus; servers that ignore `response_format` get converted below.
                if is_ogg(&out) {
                    return Ok(SpokenAudio {
                        path: out,
                        mime: "audio/ogg",
                        is_opus: true,
                        backend: kind,
                        text: text.to_owned(),
                        _dir: dir,
                    });
                }
                let renamed = dir.path().join("reply.audio");
                tokio::fs::rename(&out, &renamed)
                    .await
                    .map_err(|e| format!("rename: {e}"))?;
                renamed
            }
            SpeakPlan::Piper { bin, model } => {
                let out = dir.path().join("reply.wav");
                let mut child = Command::new(bin)
                    .arg("--model")
                    .arg(model)
                    .arg("--output_file")
                    .arg(&out)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| format!("failed to run piper: {e}"))?;
                if let Some(mut stdin) = child.stdin.take() {
                    use tokio::io::AsyncWriteExt;
                    stdin
                        .write_all(text.as_bytes())
                        .await
                        .map_err(|e| format!("piper stdin: {e}"))?;
                }
                let output = child
                    .wait_with_output()
                    .await
                    .map_err(|e| format!("piper: {e}"))?;
                check(&output, "piper", &out)?;
                out
            }
            SpeakPlan::Say(bin) => {
                let input = dir.path().join("reply.txt");
                tokio::fs::write(&input, text)
                    .await
                    .map_err(|e| format!("write text: {e}"))?;
                let out = dir.path().join("reply.aiff");
                let mut cmd = Command::new(bin);
                if let Some(v) = non_empty(self.cfg.voice.as_deref()) {
                    cmd.args(["-v", v]);
                }
                cmd.arg("-o")
                    .arg(&out)
                    .arg("-f")
                    .arg(&input)
                    .stdin(Stdio::null())
                    .kill_on_drop(true);
                let output = crate::proc::output_with_busy_retry(&mut cmd)
                    .await
                    .map_err(|e| format!("failed to run say: {e}"))?;
                check(&output, "say", &out)?;
                out
            }
            SpeakPlan::Espeak(bin) => {
                let input = dir.path().join("reply.txt");
                tokio::fs::write(&input, text)
                    .await
                    .map_err(|e| format!("write text: {e}"))?;
                let out = dir.path().join("reply.wav");
                let mut cmd = Command::new(bin);
                if let Some(v) = non_empty(self.cfg.voice.as_deref()) {
                    cmd.args(["-v", v]);
                }
                cmd.arg("-w")
                    .arg(&out)
                    .arg("-f")
                    .arg(&input)
                    .stdin(Stdio::null())
                    .kill_on_drop(true);
                let output = crate::proc::output_with_busy_retry(&mut cmd)
                    .await
                    .map_err(|e| format!("failed to run espeak: {e}"))?;
                check(&output, "espeak", &out)?;
                out
            }
        };

        // Convert to OGG/Opus for voice notes; keep the original if that is not possible.
        if let Some(ff) = self.ffmpeg() {
            let ogg = dir.path().join("reply.ogg");
            match to_opus(&ff, &raw, &ogg).await {
                Ok(()) => {
                    return Ok(SpokenAudio {
                        path: ogg,
                        mime: "audio/ogg",
                        is_opus: true,
                        backend: kind,
                        text: text.to_owned(),
                        _dir: dir,
                    });
                }
                Err(err) => {
                    tracing::warn!(error = %err, "ffmpeg could not encode Opus; sending the raw audio")
                }
            }
        }
        let mime = match raw.extension().and_then(|e| e.to_str()) {
            Some("wav") => "audio/wav",
            Some("aiff") => "audio/aiff",
            _ => "audio/mpeg",
        };
        let path = if raw.extension().is_some_and(|e| e == "audio") {
            let mp3 = dir.path().join("reply.mp3");
            tokio::fs::rename(&raw, &mp3)
                .await
                .map_err(|e| format!("rename: {e}"))?;
            mp3
        } else {
            raw
        };
        Ok(SpokenAudio {
            path,
            mime,
            is_opus: false,
            backend: kind,
            text: text.to_owned(),
            _dir: dir,
        })
    }

    async fn endpoint_speech(&self, url: &str, text: &str, out: &Path) -> Result<(), String> {
        let body = serde_json::json!({
            "model": self.endpoint_model(),
            "voice": self.endpoint_voice(),
            "input": text,
            "response_format": "opus",
        });
        let mut req = self.http.post(url).json(&body).timeout(SPEAK_TIMEOUT);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("request to {url} failed: {e}"))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("reading response from {url} failed: {e}"))?;
        if !status.is_success() {
            let detail: String = String::from_utf8_lossy(&bytes).chars().take(300).collect();
            return Err(format!("{url} returned HTTP {status}: {}", detail.trim()));
        }
        if bytes.is_empty() {
            return Err(format!("{url} returned no audio"));
        }
        tokio::fs::write(out, &bytes)
            .await
            .map_err(|e| format!("write audio: {e}"))
    }
}

fn non_empty(v: Option<&str>) -> Option<&str> {
    v.map(str::trim).filter(|s| !s.is_empty())
}

fn is_ogg(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|b| b.starts_with(b"OggS"))
}

fn check(output: &std::process::Output, tool: &str, out: &Path) -> Result<(), String> {
    if !output.status.success() {
        return Err(format!(
            "{tool} exited with {}: {}",
            output.status,
            tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    if !out.is_file() {
        return Err(format!("{tool} produced no audio"));
    }
    Ok(())
}

async fn to_opus(ffmpeg: &Path, input: &Path, out: &Path) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(input)
        .args(["-ac", "1", "-ar", "48000", "-c:a", "libopus", "-b:a", "32k"])
        .arg(out)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = crate::proc::output_with_busy_retry(&mut cmd)
        .await
        .map_err(|e| format!("failed to run ffmpeg: {e}"))?;
    check(&output, "ffmpeg", out)
}

/// Agent Markdown as plain speakable text: code blocks, tables and URLs are dropped,
/// link labels kept, Markdown markers removed, whitespace collapsed.
pub fn speech_text(markdown: &str) -> String {
    let mut lines = Vec::new();
    let mut in_code = false;
    for line in markdown.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code || t.starts_with('|') {
            continue;
        }
        let heading = t.starts_with('#');
        let t = t.trim_start_matches('#').trim_start_matches('>').trim();
        let t = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("+ "))
            .unwrap_or(t);
        let mut spoken = strip_inline(t);
        // A heading is its own sentence when read aloud.
        if heading && !spoken.is_empty() && !spoken.ends_with(['.', '!', '?', ':']) {
            spoken.push('.');
        }
        lines.push(spoken);
    }
    lines
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_inline(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // [label](url) -> label
        if c == '['
            && let Some(close) = chars[i + 1..].iter().position(|c| *c == ']')
            && chars.get(i + 2 + close) == Some(&'(')
            && let Some(paren) = chars[i + 3 + close..].iter().position(|c| *c == ')')
        {
            out.extend(&chars[i + 1..i + 1 + close]);
            i += 3 + close + paren + 1;
            continue;
        }
        if matches!(c, '*' | '`' | '~') {
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out.split_whitespace()
        .filter(|w| !w.starts_with("http://") && !w.starts_with("https://"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first `max` characters of `text`, cut after a sentence when possible.
pub fn excerpt(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let head: String = text.chars().take(max).collect();
    let sentence_end = head
        .char_indices()
        .filter(|(i, c)| {
            matches!(c, '.' | '!' | '?' | '…')
                && head[*i + c.len_utf8()..].starts_with(char::is_whitespace)
        })
        .map(|(i, c)| i + c.len_utf8())
        .next_back();
    match sentence_end {
        Some(end) if end >= head.len() / 3 => head[..end].to_owned(),
        _ => match head.rfind(char::is_whitespace) {
            Some(sp) if sp > 0 => format!("{}…", head[..sp].trim_end()),
            _ => format!("{head}…"),
        },
    }
}

// ── Process-wide speaker ─────────────────────────────────────────────────────

static SPEAKER: RwLock<Option<Arc<Speaker>>> = RwLock::new(None);

/// Installs the speaker built from `config.toml` (called once at daemon start).
pub fn install_speaker(speaker: Speaker) {
    if let Ok(mut slot) = SPEAKER.write() {
        *slot = Some(Arc::new(speaker));
    }
}

/// The installed speaker, or one with default settings.
pub fn shared_speaker() -> Arc<Speaker> {
    if let Ok(slot) = SPEAKER.read()
        && let Some(s) = slot.as_ref()
    {
        return Arc::clone(s);
    }
    Arc::new(Speaker::default())
}
