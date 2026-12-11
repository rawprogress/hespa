//! Shared voice transcription for every Hespa surface: Telegram / Discord / Slack voice
//! notes and audio attachments, composer audio attachments (TUI, Web, CLI), Playbook audio
//! and video ingest, and `hespa transcribe`.
//!
//! Backends, in the order `backend = "auto"` tries them (a failing backend falls through to
//! the next ready one):
//! 1. a custom `command` (argv, no shell; the deprecated `[telegram] whisper_cmd` maps here),
//! 2. local whisper.cpp (`whisper-cli`) with a ggml model, after converting the input to
//!    16 kHz mono WAV with `ffmpeg`,
//! 3. an OpenAI-compatible `/v1/audio/transcriptions` endpoint,
//! 4. OpenAI's Python `whisper` CLI.
//!
//! Every binary is optional and found on `PATH` at call time.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use hespa_proto::{VoiceBackend, VoiceConfig};
use serde::Serialize;

mod command;
mod http;
mod local;
mod proc;
mod speak;

pub use speak::{
    PIPER_MODEL_ENV, SpeakBackendStatus, SpeakKind, SpeakStatus, Speaker, SpokenAudio, excerpt,
    install_speaker, shared_speaker, speech_text,
};

#[cfg(test)]
mod speak_tests;
#[cfg(test)]
mod tests;

/// Environment variable naming a ggml model for whisper.cpp.
pub const MODEL_ENV: &str = "HESPA_WHISPER_MODEL";
/// Largest file sent to an HTTP endpoint (OpenAI's documented limit).
pub const MAX_HTTP_UPLOAD_BYTES: u64 = 25 * 1024 * 1024;
/// Longest transcript echoed back to a chat.
const MAX_ECHO_CHARS: usize = 600;

/// Audio file extensions Hespa transcribes.
const AUDIO_EXTENSIONS: &[&str] = &[
    "ogg", "oga", "opus", "mp3", "wav", "m4a", "flac", "aac", "amr", "wma", "weba", "caf",
];

#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    /// No backend is configured or installed.
    #[error("{0}")]
    Unavailable(String),
    /// Every ready backend failed.
    #[error("transcription failed: {0}")]
    Failed(String),
    #[error("transcription is turned off (`[voice] backend = \"off\"`)")]
    Disabled,
}

/// One transcription backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Command,
    WhisperCpp,
    Endpoint,
    OpenaiWhisper,
}

impl BackendKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Command => "custom command",
            Self::WhisperCpp => "whisper.cpp",
            Self::Endpoint => "HTTP endpoint",
            Self::OpenaiWhisper => "openai-whisper",
        }
    }
}

/// A finished transcription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transcript {
    pub text: String,
    pub backend: BackendKind,
}

/// Readiness of one backend, for `hespa doctor` and error messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackendStatus {
    pub kind: BackendKind,
    pub ready: bool,
    pub detail: String,
}

/// Overall voice status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VoiceStatus {
    pub enabled: bool,
    /// Backends in the order they are tried (only those the configured `backend` allows).
    pub backends: Vec<BackendStatus>,
    pub ffmpeg: Option<String>,
    pub echo_transcript: bool,
}

impl VoiceStatus {
    /// True when at least one backend is ready.
    pub fn available(&self) -> bool {
        self.enabled && self.backends.iter().any(|b| b.ready)
    }

    /// One-line summary such as `ready (whisper.cpp, model ggml-base.bin)`.
    pub fn summary(&self) -> String {
        if !self.enabled {
            return "off ([voice] backend = \"off\")".to_owned();
        }
        match self.backends.iter().find(|b| b.ready) {
            Some(b) => format!("ready ({}: {})", b.kind.label(), b.detail),
            None => "not available — see `hespa doctor`".to_owned(),
        }
    }
}

/// A resolved backend ready to run.
#[derive(Debug, Clone)]
enum Plan {
    Command(String),
    WhisperCpp { bin: PathBuf, model: PathBuf },
    Endpoint,
    OpenaiWhisper(PathBuf),
}

impl Plan {
    const fn kind(&self) -> BackendKind {
        match self {
            Self::Command(_) => BackendKind::Command,
            Self::WhisperCpp { .. } => BackendKind::WhisperCpp,
            Self::Endpoint => BackendKind::Endpoint,
            Self::OpenaiWhisper(_) => BackendKind::OpenaiWhisper,
        }
    }
}

/// Transcribes audio files with the backends `[voice]` allows.
#[derive(Debug, Clone)]
pub struct Transcriber {
    cfg: VoiceConfig,
    data_dir: Option<PathBuf>,
    api_key: Option<String>,
    /// `PATH` override (tests); `None` uses the process `PATH`.
    search_path: Option<OsString>,
    http: reqwest::Client,
}

impl Default for Transcriber {
    fn default() -> Self {
        Self::new(VoiceConfig::default())
    }
}

impl Transcriber {
    pub fn new(cfg: VoiceConfig) -> Self {
        let api_key = cfg
            .endpoint
            .api_key_env
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty() && !n.starts_with("secret:"))
            .and_then(|n| std::env::var(n).ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        Self {
            cfg,
            data_dir: None,
            api_key,
            search_path: None,
            http: reqwest::Client::new(),
        }
    }

    /// Looks for ggml models in `<data_dir>/models/`.
    #[must_use]
    pub fn with_data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(dir.into());
        self
    }

    /// API key for the endpoint (overrides `api_key_env`; e.g. resolved via `secret_cmd`).
    #[must_use]
    pub fn with_api_key(mut self, key: Option<String>) -> Self {
        if let Some(k) = key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()) {
            self.api_key = Some(k);
        }
        self
    }

    /// Uses `path` instead of the process `PATH` to find binaries.
    #[must_use]
    pub fn with_search_path(mut self, path: impl Into<OsString>) -> Self {
        self.search_path = Some(path.into());
        self
    }

    pub const fn config(&self) -> &VoiceConfig {
        &self.cfg
    }

    /// Whether chats should get a "Heard: …" echo.
    pub const fn echo_transcript(&self) -> bool {
        self.cfg.echo_transcript
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.cfg.timeout_secs.max(5))
    }

    fn find_bin(&self, name: &str) -> Option<PathBuf> {
        find_in_path(name, self.search_path.as_deref())
    }

    fn ffmpeg(&self) -> Option<PathBuf> {
        let name = self
            .cfg
            .ffmpeg_bin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ffmpeg");
        self.find_bin(name)
    }

    fn whisper_cpp_bin(&self) -> Option<PathBuf> {
        match self
            .cfg
            .whisper_bin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => self.find_bin(name),
            None => self
                .find_bin("whisper-cli")
                .or_else(|| self.find_bin("whisper-cpp")),
        }
    }

    /// The ggml model: `model`, then `$HESPA_WHISPER_MODEL`, then `<data_dir>/models/ggml-*.bin`.
    fn model_path(&self) -> Option<PathBuf> {
        let configured = self
            .cfg
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var(MODEL_ENV)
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
            .filter(|p| {
                p.extension().is_some_and(|e| e == "bin")
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("ggml-"))
            })
            .collect();
        models.sort();
        models.into_iter().next()
    }

    fn endpoint_url(&self) -> Option<String> {
        let base = self.cfg.endpoint.base_url.trim().trim_end_matches('/');
        (!base.is_empty()).then(|| format!("{base}/audio/transcriptions"))
    }

    fn allows(&self, kind: BackendKind) -> bool {
        match self.cfg.backend {
            VoiceBackend::Off => false,
            VoiceBackend::Auto => true,
            VoiceBackend::Local => matches!(
                kind,
                BackendKind::Command | BackendKind::WhisperCpp | BackendKind::OpenaiWhisper
            ),
            VoiceBackend::Http => kind == BackendKind::Endpoint,
        }
    }

    /// Backend readiness in try order, plus the resolved plans for the ready ones.
    fn resolve(&self) -> (Vec<BackendStatus>, Vec<Plan>) {
        let mut statuses = Vec::new();
        let mut plans = Vec::new();
        let mut push = |status: BackendStatus, plan: Option<Plan>| {
            statuses.push(status);
            if let Some(p) = plan {
                plans.push(p);
            }
        };

        if self.allows(BackendKind::Command)
            && let Some(cmd) = self
                .cfg
                .command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            push(
                BackendStatus {
                    kind: BackendKind::Command,
                    ready: true,
                    detail: format!("`{cmd}`"),
                },
                Some(Plan::Command(cmd.to_owned())),
            );
        }

        if self.allows(BackendKind::WhisperCpp) {
            let bin = self.whisper_cpp_bin();
            let model = self.model_path();
            let model_ok = model.as_ref().is_some_and(|m| m.is_file());
            // whisper.cpp reads WAV only: voice notes (OGG/Opus, WebM, M4A) need ffmpeg.
            let ffmpeg_ok = self.ffmpeg().is_some();
            let detail = match (&bin, &model) {
                (None, _) => "whisper-cli not found on PATH (install whisper.cpp)".to_owned(),
                (Some(_), Some(m)) if model_ok && !ffmpeg_ok => format!(
                    "ffmpeg not found on PATH: whisper.cpp needs it to convert voice notes (model {})",
                    m.file_name().and_then(|n| n.to_str()).unwrap_or("model")
                ),
                (Some(_), None) => format!(
                    "no ggml model: set [voice] model or ${MODEL_ENV}, or put ggml-*.bin into {}",
                    self.data_dir.as_ref().map_or_else(
                        || "<data_dir>/models/".to_owned(),
                        |d| format!("{}/", d.join("models").display())
                    )
                ),
                (Some(_), Some(m)) if !model_ok => format!("model not found: {}", m.display()),
                (Some(b), Some(m)) => format!(
                    "{} with {}",
                    b.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("whisper-cli"),
                    m.file_name().and_then(|n| n.to_str()).unwrap_or("model")
                ),
            };
            let plan = match (bin, model) {
                (Some(bin), Some(model)) if model_ok => Some(Plan::WhisperCpp { bin, model }),
                _ => None,
            };
            // Without ffmpeg it still transcribes WAV files, but is not reported ready:
            // the voice notes chats send would fail.
            push(
                BackendStatus {
                    kind: BackendKind::WhisperCpp,
                    ready: plan.is_some() && ffmpeg_ok,
                    detail,
                },
                plan,
            );
        }

        if self.allows(BackendKind::Endpoint) {
            let url = self.endpoint_url();
            let detail = url.as_ref().map_or_else(
                || "not configured ([voice.endpoint] base_url)".to_owned(),
                |u| format!("{u} (model {})", self.endpoint_model()),
            );
            push(
                BackendStatus {
                    kind: BackendKind::Endpoint,
                    ready: url.is_some(),
                    detail,
                },
                url.map(|_| Plan::Endpoint),
            );
        }

        if self.allows(BackendKind::OpenaiWhisper) {
            let bin = self.find_bin("whisper");
            push(
                BackendStatus {
                    kind: BackendKind::OpenaiWhisper,
                    ready: bin.is_some(),
                    detail: if bin.is_some() {
                        "whisper (Python) on PATH".to_owned()
                    } else {
                        "whisper (Python) not found on PATH".to_owned()
                    },
                },
                bin.map(Plan::OpenaiWhisper),
            );
        }
        (statuses, plans)
    }

    fn endpoint_model(&self) -> String {
        self.cfg
            .endpoint
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("whisper-1")
            .to_owned()
    }

    /// Current readiness of every allowed backend.
    pub fn status(&self) -> VoiceStatus {
        let enabled = self.cfg.backend != VoiceBackend::Off;
        let (backends, _) = if enabled {
            self.resolve()
        } else {
            (Vec::new(), Vec::new())
        };
        VoiceStatus {
            enabled,
            backends,
            ffmpeg: self.ffmpeg().map(|p| p.display().to_string()),
            echo_transcript: self.cfg.echo_transcript,
        }
    }

    /// True when a transcription could be attempted.
    pub fn available(&self) -> bool {
        self.status().available()
    }

    /// Message shown when no backend is ready.
    pub fn unavailable_message(&self) -> String {
        let mut msg = String::from(
            "Voice transcription is not available. Install whisper.cpp (`whisper-cli`) and \
             `ffmpeg` and download a ggml model",
        );
        match &self.data_dir {
            Some(d) => msg.push_str(&format!(" into {}", d.join("models").display())),
            None => msg.push_str(" (set `[voice] model`)"),
        }
        msg.push_str(
            ", or set `[voice.endpoint] base_url` to an OpenAI-compatible \
             /v1/audio/transcriptions server. `hespa doctor` shows what is missing.",
        );
        msg
    }

    /// Transcribes `path`, trying each ready backend in order (`[voice] timeout_secs` each).
    pub async fn transcribe(&self, path: &Path) -> Result<Transcript, VoiceError> {
        self.transcribe_with_timeout(path, self.timeout()).await
    }

    /// Like [`Self::transcribe`] with an explicit per-backend timeout (long recordings such
    /// as podcasts and videos ingested into Playbooks).
    pub async fn transcribe_with_timeout(
        &self,
        path: &Path,
        timeout: Duration,
    ) -> Result<Transcript, VoiceError> {
        if self.cfg.backend == VoiceBackend::Off {
            return Err(VoiceError::Disabled);
        }
        if !path.is_file() {
            return Err(VoiceError::Failed(format!(
                "audio file not found: {}",
                path.display()
            )));
        }
        let (_, plans) = self.resolve();
        if plans.is_empty() {
            return Err(VoiceError::Unavailable(self.unavailable_message()));
        }
        let mut errors = Vec::new();
        for plan in plans {
            let kind = plan.kind();
            let result = tokio::time::timeout(timeout, self.run(&plan, path))
                .await
                .unwrap_or_else(|_| Err(format!("timed out after {}s", timeout.as_secs())));
            match result.map(|t| clean_transcript(&t)) {
                Ok(text) if !text.is_empty() => {
                    return Ok(Transcript {
                        text,
                        backend: kind,
                    });
                }
                Ok(_) => errors.push(format!("{}: no speech detected", kind.label())),
                Err(err) => {
                    tracing::warn!(backend = kind.label(), error = %err, "voice backend failed");
                    errors.push(format!("{}: {err}", kind.label()));
                }
            }
        }
        Err(VoiceError::Failed(errors.join("; ")))
    }

    async fn run(&self, plan: &Plan, path: &Path) -> Result<String, String> {
        match plan {
            Plan::Command(cmd) => command::run(cmd, path).await,
            Plan::WhisperCpp { bin, model } => {
                local::whisper_cpp(
                    bin,
                    model,
                    self.ffmpeg().as_deref(),
                    &self.cfg.language,
                    path,
                )
                .await
            }
            Plan::Endpoint => {
                let url = self.endpoint_url().ok_or("endpoint not configured")?;
                http::transcribe(
                    &self.http,
                    &url,
                    &self.endpoint_model(),
                    self.api_key.as_deref(),
                    &self.cfg.language,
                    path,
                )
                .await
            }
            Plan::OpenaiWhisper(bin) => local::openai_whisper(bin, &self.cfg.language, path).await,
        }
    }
}

/// Maps the deprecated `[telegram] whisper_cmd` onto `[voice]` when `[voice] command` is
/// unset. A whisper.cpp command (`whisper-cli -m <model> …`) becomes the whisper.cpp
/// backend, so the audio is converted with ffmpeg first (whisper.cpp cannot decode
/// Telegram's Opus voice notes) and timestamps are suppressed; anything else becomes the
/// custom `command`.
pub fn apply_legacy_whisper_cmd(cfg: &mut VoiceConfig, whisper_cmd: Option<&str>) {
    let Some(cmd) = whisper_cmd.map(str::trim).filter(|c| !c.is_empty()) else {
        return;
    };
    if cfg.command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
        return;
    }
    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    let program = tokens.first().copied().unwrap_or_default();
    let base = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let model = tokens
        .windows(2)
        .find(|w| w[0] == "-m" || w[0] == "--model")
        .map(|w| w[1]);
    if matches!(base, "whisper-cli" | "whisper-cpp")
        && !cmd.contains("{input}")
        && let Some(model) = model
    {
        if cfg.whisper_bin.is_none() {
            cfg.whisper_bin = Some(program.to_owned());
        }
        if cfg.model.is_none() {
            cfg.model = Some(model.to_owned());
        }
        return;
    }
    cfg.command = Some(cmd.to_owned());
}

// ── Process-wide transcriber ─────────────────────────────────────────────────

static SHARED: RwLock<Option<Arc<Transcriber>>> = RwLock::new(None);

/// Installs the transcriber built from `config.toml` (called once at daemon start).
pub fn install(transcriber: Transcriber) {
    if let Ok(mut slot) = SHARED.write() {
        *slot = Some(Arc::new(transcriber));
    }
}

/// The installed transcriber, or one with default settings (auto-detection only).
pub fn shared() -> Arc<Transcriber> {
    if let Ok(slot) = SHARED.read()
        && let Some(t) = slot.as_ref()
    {
        return Arc::clone(t);
    }
    Arc::new(Transcriber::default())
}

// ── Helpers ──────────────────────────────────────────────────────────────────

/// True for audio files by media type (`audio/*`) or extension.
pub fn is_audio(path: &str, media_type: Option<&str>) -> bool {
    if media_type.is_some_and(|m| m.trim().to_ascii_lowercase().starts_with("audio/")) {
        return true;
    }
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// `Heard: …` line echoed to a chat (long transcripts are shortened).
pub fn heard_line(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() > MAX_ECHO_CHARS {
        let short: String = trimmed.chars().take(MAX_ECHO_CHARS).collect();
        format!("Heard: {}…", short.trim_end())
    } else {
        format!("Heard: {trimmed}")
    }
}

/// Removes whisper timestamps (`[00:00:00.000 --> 00:00:02.000]`), blank-audio markers and
/// line breaks between segments.
pub fn clean_transcript(raw: &str) -> String {
    let mut parts = Vec::new();
    for line in raw.lines() {
        let mut line = line.trim();
        if line.starts_with('[')
            && let Some(end) = line.find(']')
            && line[..end].contains("-->")
        {
            line = line[end + 1..].trim();
        }
        if line.is_empty()
            || matches!(
                line,
                "[BLANK_AUDIO]" | "(silence)" | "[silence]" | "[ Silence ]" | "[MUSIC]"
            )
        {
            continue;
        }
        parts.push(line);
    }
    parts.join(" ").trim().to_owned()
}

fn expand_home(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

/// Finds an executable: paths containing `/` are checked directly, names are looked up in
/// `search_path` (or `PATH`).
pub fn find_in_path(name: &str, search_path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        let p = expand_home(name);
        return is_executable(&p).then_some(p);
    }
    let path = match search_path {
        Some(p) => p.to_os_string(),
        None => std::env::var_os("PATH")?,
    };
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}
