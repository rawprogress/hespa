//! Durable disk-backed outbound delivery queue (`<data_dir>/outbound-<channel>.jsonl`).
//!
//! Failed channel sends are persisted as JSONL and retried with exponential backoff plus
//! jitter for up to [`OUTBOUND_MAX_AGE_SECS`] (24 hours), honoring server-provided
//! `retry_after` hints. Every entry tracks the chunks that are still undelivered, so a retry of
//! a long, multi-chunk message only sends what is missing — also across restarts.
//!
//! Interactive permission prompts are queued too, but they are dropped as soon as the
//! permission is resolved elsewhere (and on restart, when their pending request no longer
//! exists). Entries that exhaust the retry window become dead letters: they are appended to
//! `<data_dir>/outbound-<channel>.dead.jsonl` and handed back to the bridge so it can surface
//! them to the operator through the daemon Inbox.
//!
//! Queue files written by older versions (`attempts` / `next_retry_epoch_secs` lines without
//! chunk tracking) still load: their text is re-chunked on load.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hespa_proto::{ChannelKind, ClientFrame};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};
use uuid::Uuid;

use crate::ChannelError;
use crate::common::truncate_chars;

/// Base backoff delay in seconds for the first retry attempt.
pub const OUTBOUND_BASE_BACKOFF_SECS: i64 = 2;

/// Ceiling for a single exponential backoff step in seconds (30 minutes).
pub const OUTBOUND_MAX_BACKOFF_SECS: i64 = 30 * 60;

/// Total retry window in seconds before an entry becomes a dead letter (24 hours).
pub const OUTBOUND_MAX_AGE_SECS: i64 = 24 * 60 * 60;

/// Symmetric jitter applied to every backoff step, in permille (±20 %).
pub const OUTBOUND_JITTER_PERMILLE: i64 = 200;

/// Maximum dead-letter records kept in `outbound-<channel>.dead.jsonl`.
pub const OUTBOUND_DEAD_LETTER_KEEP: usize = 200;

/// Interval between outbound retry sweeps in channel sender loops.
pub(crate) const OUTBOUND_RETRY_TICK: Duration = Duration::from_secs(5);

/// Maximum characters of the last error message stored per entry.
const LAST_ERROR_MAX_CHARS: usize = 500;

/// Maximum characters of message text included in dead-letter previews.
pub const DEAD_LETTER_PREVIEW_CHARS: usize = 280;

/// Splits a message into channel-sized chunks (each channel passes its own splitter).
pub type Chunker = fn(&str) -> Vec<String>;

/// What a queued outbound entry represents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundKind {
    /// Regular bot/bridge text (the only kind older queue files contain).
    #[default]
    Message,
    /// Interactive permission prompt; dropped once the permission is resolved elsewhere.
    PermissionPrompt,
    /// Inbox digest push; the item already lives in the Inbox, so it is never reported back.
    InboxDigest,
}

impl OutboundKind {
    #[must_use]
    pub fn is_message(&self) -> bool {
        *self == Self::Message
    }
}

/// One queued outbound message persisted to `<data_dir>/outbound-<channel>.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutboundEntry {
    pub id: Uuid,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_ts: Option<String>,
    /// Full original text (used for previews and for lines written by older versions).
    pub text: String,
    pub attempts: u32,
    pub next_retry_epoch_secs: i64,
    pub created_at_epoch_secs: i64,
    #[serde(default, skip_serializing_if = "OutboundKind::is_message")]
    pub kind: OutboundKind,
    /// Chunks that still have to be delivered, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_chunks: Vec<String>,
    /// Permission request id for [`OutboundKind::PermissionPrompt`] entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Channel-specific interactive markup (inline keyboard, components, Block Kit blocks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markup: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl OutboundEntry {
    /// Short, single-line preview of the undelivered text for operator notices.
    #[must_use]
    pub fn preview(&self) -> String {
        let source = if self.pending_chunks.is_empty() {
            self.text.clone()
        } else {
            self.pending_chunks.join("\n")
        };
        let flat = source.split_whitespace().collect::<Vec<_>>().join(" ");
        truncate_chars(&flat, DEAD_LETTER_PREVIEW_CHARS)
    }
}

/// A new outbound item to enqueue after a failed first send.
#[derive(Debug, Clone, Default)]
pub struct OutboundItem {
    pub target: String,
    pub thread_ts: Option<String>,
    pub text: String,
    pub kind: OutboundKind,
    /// Remaining chunks; empty means "chunk the full text with the queue's chunker".
    pub pending_chunks: Vec<String>,
    pub request_id: Option<String>,
    pub markup: Option<Value>,
}

impl OutboundItem {
    #[must_use]
    pub fn message(
        target: impl Into<String>,
        thread_ts: Option<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            target: target.into(),
            thread_ts,
            text: text.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn inbox_digest(
        target: impl Into<String>,
        thread_ts: Option<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            kind: OutboundKind::InboxDigest,
            ..Self::message(target, thread_ts, text)
        }
    }

    #[must_use]
    pub fn permission_prompt(
        target: impl Into<String>,
        thread_ts: Option<String>,
        text: impl Into<String>,
        request_id: impl Into<String>,
        markup: Value,
    ) -> Self {
        Self {
            kind: OutboundKind::PermissionPrompt,
            request_id: Some(request_id.into()),
            markup: Some(markup),
            ..Self::message(target, thread_ts, text)
        }
    }

    /// Restricts the item to the chunks that were not delivered yet.
    #[must_use]
    pub fn with_pending_chunks(mut self, chunks: Vec<String>) -> Self {
        self.pending_chunks = chunks;
        self
    }
}

/// A partially or fully failed chunked send: how many chunks went out before `error`.
#[derive(Debug)]
pub struct ChunkSendError {
    pub delivered: usize,
    pub error: ChannelError,
}

impl ChunkSendError {
    #[must_use]
    pub fn new(delivered: usize, error: ChannelError) -> Self {
        Self { delivered, error }
    }

    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        self.error.retry_after()
    }
}

impl std::fmt::Display for ChunkSendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} (after {} delivered chunk(s))",
            self.error, self.delivered
        )
    }
}

/// A permanently undeliverable entry, recorded in `outbound-<channel>.dead.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeadLetter {
    pub entry: OutboundEntry,
    pub dead_at_epoch_secs: i64,
    pub reason: String,
}

impl DeadLetter {
    /// Daemon report surfacing this dead letter in the Inbox.
    ///
    /// Inbox digests are never reported back: their content already lives in the Inbox, and
    /// reporting them would create a new digest push for every undeliverable one.
    #[must_use]
    pub fn inbox_report(&self, channel: ChannelKind, bot: Option<&str>) -> Option<ClientFrame> {
        if self.entry.kind == OutboundKind::InboxDigest {
            return None;
        }
        Some(ClientFrame::ReportOutboundDeadLetter {
            channel,
            target: self.entry.target.clone(),
            bot: bot
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .map(str::to_owned),
            preview: self.entry.preview(),
            error: self.reason.clone(),
            attempts: self.entry.attempts,
            first_failed_at: DateTime::from_timestamp(self.entry.created_at_epoch_secs, 0)
                .unwrap_or_else(Utc::now),
        })
    }
}

/// Result of [`OutboundQueue::mark_failed`].
#[derive(Debug, Clone, PartialEq)]
pub enum RetryOutcome {
    /// The entry stays queued for another attempt.
    Scheduled {
        attempts: u32,
        next_retry_epoch_secs: i64,
    },
    /// Every pending chunk was delivered after all; the entry is gone.
    Delivered,
    /// The retry window is exhausted; the entry moved to the dead-letter file.
    DeadLettered(Box<DeadLetter>),
    /// No entry with that id exists (already delivered or dropped).
    Unknown,
}

/// JSONL-backed retry queue for failed outbound channel sends.
#[derive(Debug)]
pub struct OutboundQueue {
    path: PathBuf,
    dead_path: PathBuf,
    entries: Vec<OutboundEntry>,
    max_age_secs: i64,
    chunker: Chunker,
}

impl OutboundQueue {
    /// Opens (or creates on first write) `<data_dir>/outbound-<channel>.jsonl`.
    #[must_use]
    pub fn open(data_dir: &Path, channel: &str, chunker: Chunker) -> Self {
        let safe_channel: String = channel
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let file_name = if safe_channel.is_empty() {
            "outbound-channel.jsonl".to_owned()
        } else {
            format!("outbound-{safe_channel}.jsonl")
        };
        Self::with_path(data_dir.join(file_name), OUTBOUND_MAX_AGE_SECS, chunker)
    }

    /// Opens a queue backed by an explicit JSONL file path and retry window.
    #[must_use]
    pub fn with_path(path: PathBuf, max_age_secs: i64, chunker: Chunker) -> Self {
        let dead_path = path.with_extension("dead.jsonl");
        let mut queue = Self {
            path,
            dead_path,
            entries: Vec::new(),
            max_age_secs: max_age_secs.max(1),
            chunker,
        };
        queue.load();
        queue
    }

    fn load(&mut self) {
        let Ok(raw) = std::fs::read_to_string(&self.path) else {
            return;
        };
        let mut changed = false;
        let mut stale_prompts = 0_usize;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(mut entry) = serde_json::from_str::<OutboundEntry>(trimmed) else {
                warn!(path = %self.path.display(), "skipping unreadable outbound queue line");
                changed = true;
                continue;
            };
            if entry.kind == OutboundKind::PermissionPrompt {
                // Pending permission requests and their button callbacks do not survive a
                // restart, so a prompt queued by a previous process can no longer be answered.
                stale_prompts += 1;
                changed = true;
                continue;
            }
            if entry.pending_chunks.is_empty() {
                // Line written by an older version: chunk the full text now.
                entry.pending_chunks = self.chunk(&entry.text);
                changed = true;
            }
            if entry.pending_chunks.is_empty() {
                continue;
            }
            self.entries.push(entry);
        }
        if stale_prompts > 0 {
            info!(
                count = stale_prompts,
                "dropped stale queued permission prompts from a previous run"
            );
        }
        if changed {
            self.persist();
        }
    }

    fn chunk(&self, text: &str) -> Vec<String> {
        (self.chunker)(text)
            .into_iter()
            .filter(|c| !c.trim().is_empty())
            .collect()
    }

    /// Path of the dead-letter record file (`outbound-<channel>.dead.jsonl`).
    #[must_use]
    pub fn dead_letter_path(&self) -> &Path {
        &self.dead_path
    }

    /// Exponential backoff without jitter for `attempt` (`1..=N`), capped at
    /// [`OUTBOUND_MAX_BACKOFF_SECS`].
    #[must_use]
    pub fn backoff_secs(attempt: u32) -> i64 {
        let exp = attempt.saturating_sub(1).min(20);
        OUTBOUND_BASE_BACKOFF_SECS
            .saturating_mul(1_i64 << exp)
            .min(OUTBOUND_MAX_BACKOFF_SECS)
    }

    /// Delay before the next attempt: jittered backoff, never shorter than `retry_after`.
    ///
    /// The jitter is derived deterministically from the entry id and attempt so retries of
    /// different entries spread out while the schedule stays reproducible in tests.
    #[must_use]
    pub fn retry_delay_secs(id: Uuid, attempt: u32, retry_after: Option<Duration>) -> i64 {
        let base = Self::backoff_secs(attempt);
        let jittered = base
            .saturating_mul(jitter_permille(id, attempt))
            .checked_div(1000)
            .unwrap_or(base)
            .max(1);
        let floor = retry_after.map_or(0, |d| {
            let whole = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
            let rounded = if d.subsec_nanos() > 0 {
                whole.saturating_add(1)
            } else {
                whole
            };
            rounded.min(OUTBOUND_MAX_AGE_SECS)
        });
        jittered.max(floor)
    }

    /// Enqueues a failed outbound send for future retry and persists the JSONL file.
    ///
    /// Returns `None` when the item has nothing left to deliver.
    pub fn enqueue(
        &mut self,
        item: OutboundItem,
        now_secs: i64,
        retry_after: Option<Duration>,
        error: &str,
    ) -> Option<Uuid> {
        let pending_chunks = if item.pending_chunks.is_empty() {
            self.chunk(&item.text)
        } else {
            item.pending_chunks
        };
        if pending_chunks.is_empty() {
            return None;
        }
        let id = Uuid::new_v4();
        let entry = OutboundEntry {
            id,
            target: item.target,
            thread_ts: item.thread_ts,
            text: item.text,
            attempts: 1,
            next_retry_epoch_secs: now_secs.saturating_add(Self::retry_delay_secs(
                id,
                1,
                retry_after,
            )),
            created_at_epoch_secs: now_secs,
            kind: item.kind,
            pending_chunks,
            request_id: item.request_id,
            markup: item.markup,
            last_error: Some(truncate_chars(error, LAST_ERROR_MAX_CHARS)),
        };
        self.entries.push(entry);
        self.persist();
        Some(id)
    }

    /// Returns a snapshot of entries whose `next_retry_epoch_secs <= now_secs`.
    #[must_use]
    pub fn due_entries(&self, now_secs: i64) -> Vec<OutboundEntry> {
        self.entries
            .iter()
            .filter(|e| e.next_retry_epoch_secs <= now_secs)
            .cloned()
            .collect()
    }

    /// Returns a snapshot of every queued entry.
    #[must_use]
    pub fn entries(&self) -> &[OutboundEntry] {
        &self.entries
    }

    /// Removes a successfully delivered entry and persists the queue.
    pub fn mark_delivered(&mut self, id: Uuid) {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() != before {
            self.persist();
        }
    }

    /// Records another failed attempt after `delivered_chunks` of the pending chunks went out.
    ///
    /// Delivered chunks are removed from the entry so the next attempt only sends what is
    /// missing. Once the retry window is exhausted the entry becomes a dead letter.
    pub fn mark_failed(
        &mut self,
        id: Uuid,
        now_secs: i64,
        delivered_chunks: usize,
        retry_after: Option<Duration>,
        error: &str,
    ) -> RetryOutcome {
        self.record_failure(id, now_secs, delivered_chunks, retry_after, error, false)
    }

    /// Dead-letters an item whose first send was permanently refused, without queueing it.
    /// Returns `None` when the item has nothing to deliver.
    pub fn reject_new(
        &mut self,
        item: OutboundItem,
        now_secs: i64,
        error: &str,
    ) -> Option<DeadLetter> {
        let id = self.enqueue(item, now_secs, None, error)?;
        let idx = self.entries.iter().position(|e| e.id == id)?;
        let entry = self.entries.remove(idx);
        let dead = DeadLetter {
            reason: truncate_chars(error, LAST_ERROR_MAX_CHARS),
            entry,
            dead_at_epoch_secs: now_secs,
        };
        self.persist();
        self.append_dead_letter(&dead);
        Some(dead)
    }

    /// Records a permanent failure (the platform refused the message for good): whatever is
    /// still pending becomes a dead letter immediately instead of being retried.
    pub fn mark_rejected(
        &mut self,
        id: Uuid,
        now_secs: i64,
        delivered_chunks: usize,
        error: &str,
    ) -> RetryOutcome {
        self.record_failure(id, now_secs, delivered_chunks, None, error, true)
    }

    fn record_failure(
        &mut self,
        id: Uuid,
        now_secs: i64,
        delivered_chunks: usize,
        retry_after: Option<Duration>,
        error: &str,
        permanent: bool,
    ) -> RetryOutcome {
        let Some(idx) = self.entries.iter().position(|e| e.id == id) else {
            return RetryOutcome::Unknown;
        };
        let max_age = self.max_age_secs;
        let entry = &mut self.entries[idx];
        let drained = delivered_chunks.min(entry.pending_chunks.len());
        entry.pending_chunks.drain(..drained);
        if entry.pending_chunks.is_empty() {
            self.entries.remove(idx);
            self.persist();
            return RetryOutcome::Delivered;
        }
        entry.attempts = entry.attempts.saturating_add(1);
        entry.last_error = Some(truncate_chars(error, LAST_ERROR_MAX_CHARS));
        let deadline = entry.created_at_epoch_secs.saturating_add(max_age);
        if permanent || now_secs >= deadline {
            let entry = self.entries.remove(idx);
            let dead = DeadLetter {
                reason: entry.last_error.clone().unwrap_or_default(),
                entry,
                dead_at_epoch_secs: now_secs,
            };
            self.persist();
            self.append_dead_letter(&dead);
            return RetryOutcome::DeadLettered(Box::new(dead));
        }
        let delay = Self::retry_delay_secs(entry.id, entry.attempts, retry_after);
        entry.next_retry_epoch_secs = now_secs.saturating_add(delay).min(deadline);
        let outcome = RetryOutcome::Scheduled {
            attempts: entry.attempts,
            next_retry_epoch_secs: entry.next_retry_epoch_secs,
        };
        self.persist();
        outcome
    }

    /// Drops every queued prompt for `request_id` (resolved elsewhere). Returns how many.
    pub fn drop_permission_prompt(&mut self, request_id: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| {
            !(e.kind == OutboundKind::PermissionPrompt
                && e.request_id.as_deref() == Some(request_id))
        });
        let dropped = before - self.entries.len();
        if dropped > 0 {
            self.persist();
        }
        dropped
    }

    /// Reads the dead-letter records currently on disk (oldest first).
    #[must_use]
    pub fn dead_letters(&self) -> Vec<DeadLetter> {
        std::fs::read_to_string(&self.dead_path)
            .map(|raw| {
                raw.lines()
                    .filter_map(|l| serde_json::from_str::<DeadLetter>(l.trim()).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn append_dead_letter(&self, dead: &DeadLetter) {
        let mut records = self.dead_letters();
        records.push(dead.clone());
        let skip = records.len().saturating_sub(OUTBOUND_DEAD_LETTER_KEEP);
        let lines: Vec<String> = records
            .iter()
            .skip(skip)
            .filter_map(|r| serde_json::to_string(r).ok())
            .collect();
        write_lines_atomically(&self.dead_path, &lines);
    }

    fn persist(&self) {
        let lines: Vec<String> = self
            .entries
            .iter()
            .filter_map(|e| serde_json::to_string(e).ok())
            .collect();
        write_lines_atomically(&self.path, &lines);
    }
}

fn write_lines_atomically(path: &Path, lines: &[String]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut out = String::new();
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp_path = PathBuf::from(tmp);
    let written =
        std::fs::write(&tmp_path, &out).is_ok() && std::fs::rename(&tmp_path, path).is_ok();
    if !written {
        let _ = std::fs::remove_file(&tmp_path);
        if let Err(err) = std::fs::write(path, &out) {
            warn!(path = %path.display(), error = %err, "failed persisting outbound queue");
        }
    }
}

/// Deterministic per-(entry, attempt) jitter factor in permille within
/// `1000 ± OUTBOUND_JITTER_PERMILLE` (splitmix64 finalizer over the id and attempt).
fn jitter_permille(id: Uuid, attempt: u32) -> i64 {
    let raw = id.as_u128();
    let mut x = (raw as u64)
        ^ ((raw >> 64) as u64)
        ^ u64::from(attempt).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    let span = u64::try_from(2 * OUTBOUND_JITTER_PERMILLE + 1).unwrap_or(1);
    let offset = i64::try_from(x % span).unwrap_or(0);
    1000 - OUTBOUND_JITTER_PERMILLE + offset
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn word_chunker(text: &str) -> Vec<String> {
        text.split('|').map(str::to_owned).collect()
    }

    fn queue_at(path: &Path) -> OutboundQueue {
        OutboundQueue::with_path(path.to_path_buf(), OUTBOUND_MAX_AGE_SECS, word_chunker)
    }

    #[test]
    fn backoff_schedule_doubles_caps_and_stays_within_jitter_bounds() {
        assert_eq!(OutboundQueue::backoff_secs(1), 2);
        assert_eq!(OutboundQueue::backoff_secs(2), 4);
        assert_eq!(OutboundQueue::backoff_secs(5), 32);
        assert_eq!(OutboundQueue::backoff_secs(10), 1024);
        assert_eq!(OutboundQueue::backoff_secs(11), OUTBOUND_MAX_BACKOFF_SECS);
        assert_eq!(OutboundQueue::backoff_secs(500), OUTBOUND_MAX_BACKOFF_SECS);

        let mut distinct = std::collections::HashSet::new();
        for _ in 0..64 {
            let id = Uuid::new_v4();
            for attempt in 1..=40 {
                let base = OutboundQueue::backoff_secs(attempt);
                let delay = OutboundQueue::retry_delay_secs(id, attempt, None);
                assert!(delay >= (base * 8 / 10).max(1), "{delay} < 80% of {base}");
                assert!(delay <= base * 12 / 10, "{delay} > 120% of {base}");
                // Deterministic for the same entry and attempt.
                assert_eq!(delay, OutboundQueue::retry_delay_secs(id, attempt, None));
            }
            distinct.insert(OutboundQueue::retry_delay_secs(id, 12, None));
        }
        assert!(
            distinct.len() > 1,
            "jitter must spread retries across entries"
        );
    }

    #[test]
    fn retry_after_sets_a_floor_for_the_next_attempt() {
        let id = Uuid::new_v4();
        assert_eq!(
            OutboundQueue::retry_delay_secs(id, 1, Some(Duration::from_secs(90))),
            90
        );
        assert_eq!(
            OutboundQueue::retry_delay_secs(id, 1, Some(Duration::from_millis(2_500))),
            3
        );
        // A huge hint is bounded by the retry window.
        assert_eq!(
            OutboundQueue::retry_delay_secs(id, 1, Some(Duration::from_secs(10_000_000))),
            OUTBOUND_MAX_AGE_SECS
        );

        let tmp = tempfile::tempdir().expect("tempdir");
        let mut q = queue_at(&tmp.path().join("outbound-telegram.jsonl"));
        let id = q
            .enqueue(
                OutboundItem::message("42", None, "hi"),
                1_000,
                Some(Duration::from_secs(120)),
                "429",
            )
            .expect("queued");
        assert_eq!(q.entries()[0].next_retry_epoch_secs, 1_120);
        match q.mark_failed(id, 1_120, 0, Some(Duration::from_secs(600)), "429 again") {
            RetryOutcome::Scheduled {
                attempts,
                next_retry_epoch_secs,
            } => {
                assert_eq!(attempts, 2);
                assert_eq!(next_retry_epoch_secs, 1_720);
            }
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    #[test]
    fn entries_retry_for_about_a_day_then_become_dead_letters() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("outbound-discord.jsonl");
        let mut q = queue_at(&path);
        let start = 10_000;
        let id = q
            .enqueue(
                OutboundItem::message("chan", None, "hello"),
                start,
                None,
                "HTTP 502",
            )
            .expect("queued");

        let mut now;
        let mut attempts = 1;
        let dead = loop {
            now = q.entries()[0].next_retry_epoch_secs;
            match q.mark_failed(id, now, 0, None, "HTTP 502") {
                RetryOutcome::Scheduled {
                    next_retry_epoch_secs,
                    ..
                } => {
                    attempts += 1;
                    assert!(next_retry_epoch_secs > now);
                    assert!(next_retry_epoch_secs - now <= OUTBOUND_MAX_BACKOFF_SECS * 12 / 10);
                    assert!(next_retry_epoch_secs <= start + OUTBOUND_MAX_AGE_SECS);
                }
                RetryOutcome::DeadLettered(dead) => break dead,
                other => panic!("unexpected outcome {other:?}"),
            }
            assert!(attempts < 500, "retry loop must terminate");
        };
        // Gave up exactly at the 24 h deadline, well past the old ~62 s budget.
        assert_eq!(now, start + OUTBOUND_MAX_AGE_SECS);
        assert!(
            attempts > 40,
            "expected many retries over 24h, got {attempts}"
        );
        assert_eq!(dead.entry.target, "chan");
        assert_eq!(dead.reason, "HTTP 502");
        assert!(q.is_empty());

        // Dead letter is durable and the live queue file is empty.
        let reloaded = queue_at(&path);
        assert!(reloaded.is_empty());
        let records = reloaded.dead_letters();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].entry.id, id);
        assert_eq!(records[0].entry.preview(), "hello");
    }

    #[test]
    fn partial_chunk_progress_survives_restart_and_only_missing_chunks_are_retried() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("outbound-slack.jsonl");
        let mut q = queue_at(&path);
        // First send delivered chunk "a" and failed on "b": only "b|c" are queued.
        let id = q
            .enqueue(
                OutboundItem::message("C1", Some("17.1".to_owned()), "a|b|c")
                    .with_pending_chunks(vec!["b".to_owned(), "c".to_owned()]),
                100,
                None,
                "timeout",
            )
            .expect("queued");

        let mut reloaded = queue_at(&path);
        assert_eq!(reloaded.entries()[0].pending_chunks, vec!["b", "c"]);
        assert_eq!(reloaded.entries()[0].thread_ts.as_deref(), Some("17.1"));

        // Retry delivers "b" then fails on "c".
        assert!(matches!(
            reloaded.mark_failed(id, 200, 1, None, "timeout"),
            RetryOutcome::Scheduled { attempts: 2, .. }
        ));
        let mut after_restart = queue_at(&path);
        assert_eq!(after_restart.entries()[0].pending_chunks, vec!["c"]);
        assert_eq!(after_restart.entries()[0].text, "a|b|c");

        // Reporting every remaining chunk as delivered completes the entry.
        assert_eq!(
            after_restart.mark_failed(id, 300, 1, None, "late error"),
            RetryOutcome::Delivered
        );
        assert!(queue_at(&path).is_empty());
    }

    #[test]
    fn legacy_queue_lines_load_and_are_rechunked() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("outbound-telegram.jsonl");
        let legacy = json!({
            "id": Uuid::new_v4(),
            "target": "42",
            "text": "one|two",
            "attempts": 5,
            "next_retry_epoch_secs": 1_000,
            "created_at_epoch_secs": 900,
        });
        let legacy_slack = json!({
            "id": Uuid::new_v4(),
            "target": "C9",
            "thread_ts": "1.2",
            "text": "solo",
            "attempts": 1,
            "next_retry_epoch_secs": 1_000,
            "created_at_epoch_secs": 900,
        });
        std::fs::write(&path, format!("{legacy}\n\nnot json\n{legacy_slack}\n"))
            .expect("write legacy");

        let q = queue_at(&path);
        assert_eq!(q.len(), 2);
        assert_eq!(q.entries()[0].pending_chunks, vec!["one", "two"]);
        assert_eq!(q.entries()[0].kind, OutboundKind::Message);
        assert_eq!(q.entries()[0].attempts, 5);
        assert_eq!(q.entries()[1].thread_ts.as_deref(), Some("1.2"));
        assert_eq!(q.due_entries(1_000).len(), 2);

        // The migrated file round-trips with the new fields.
        let again = queue_at(&path);
        assert_eq!(again.entries(), q.entries());
    }

    #[test]
    fn permission_prompts_are_queued_dropped_on_resolution_and_on_restart() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("outbound-telegram.jsonl");
        let mut q = queue_at(&path);
        let markup = json!({"inline_keyboard": [[{"text": "Allow Once", "callback_data": "x"}]]});
        q.enqueue(
            OutboundItem::permission_prompt("42", None, "Allow Bash?", "req-1", markup.clone()),
            10,
            None,
            "HTTP 500",
        )
        .expect("queued");
        q.enqueue(
            OutboundItem::permission_prompt("42", None, "Allow Edit?", "req-2", markup.clone()),
            10,
            None,
            "HTTP 500",
        )
        .expect("queued");
        q.enqueue(
            OutboundItem::message("42", None, "plain"),
            10,
            None,
            "HTTP 500",
        )
        .expect("queued");
        assert_eq!(q.len(), 3);
        let prompt = &q.entries()[0];
        assert_eq!(prompt.kind, OutboundKind::PermissionPrompt);
        assert_eq!(prompt.request_id.as_deref(), Some("req-1"));
        assert_eq!(prompt.markup.as_ref(), Some(&markup));

        // Resolved elsewhere: only that prompt is dropped.
        assert_eq!(q.drop_permission_prompt("req-1"), 1);
        assert_eq!(q.drop_permission_prompt("req-1"), 0);
        assert_eq!(q.len(), 2);

        // After a restart the remaining prompt is stale; plain messages survive.
        let reloaded = queue_at(&path);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded.entries()[0].text, "plain");
    }

    #[test]
    fn mark_delivered_and_empty_items_keep_the_file_consistent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut q = OutboundQueue::open(tmp.path(), "tele/gram", word_chunker);
        assert!(
            q.enqueue(OutboundItem::message("42", None, "  "), 1, None, "x")
                .is_none()
        );
        let id = q
            .enqueue(
                OutboundItem::inbox_digest("42", None, "digest"),
                1,
                None,
                "x",
            )
            .expect("queued");
        assert_eq!(q.entries()[0].kind, OutboundKind::InboxDigest);
        q.mark_delivered(id);
        assert!(q.is_empty());
        assert!(tmp.path().join("outbound-telegram.jsonl").exists());
        assert!(OutboundQueue::open(tmp.path(), "telegram", word_chunker).is_empty());
        assert_eq!(q.mark_failed(id, 2, 0, None, "x"), RetryOutcome::Unknown);
    }

    #[test]
    fn dead_letters_become_inbox_reports_except_for_inbox_digests() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut q = OutboundQueue::with_path(tmp.path().join("q.jsonl"), 60, word_chunker);
        let msg = q
            .enqueue(
                OutboundItem::message("42", None, "build  done|\nall green"),
                1_700_000_000,
                None,
                "HTTP 502",
            )
            .expect("queued");
        let digest = q
            .enqueue(
                OutboundItem::inbox_digest("42", None, "digest"),
                1_700_000_000,
                None,
                "HTTP 502",
            )
            .expect("queued");
        let RetryOutcome::DeadLettered(dead_msg) =
            q.mark_failed(msg, 1_700_000_100, 0, None, "HTTP 503")
        else {
            panic!("expected dead letter");
        };
        let RetryOutcome::DeadLettered(dead_digest) =
            q.mark_failed(digest, 1_700_000_100, 0, None, "HTTP 503")
        else {
            panic!("expected dead letter");
        };
        assert!(
            dead_digest
                .inbox_report(ChannelKind::Telegram, Some("default"))
                .is_none()
        );
        match dead_msg.inbox_report(ChannelKind::Telegram, Some(" default ")) {
            Some(ClientFrame::ReportOutboundDeadLetter {
                channel,
                target,
                bot,
                preview,
                error,
                attempts,
                first_failed_at,
            }) => {
                assert_eq!(channel, ChannelKind::Telegram);
                assert_eq!(target, "42");
                assert_eq!(bot.as_deref(), Some("default"));
                assert_eq!(preview, "build done all green");
                assert_eq!(error, "HTTP 503");
                assert_eq!(attempts, 2);
                assert_eq!(first_failed_at.timestamp(), 1_700_000_000);
            }
            other => panic!("unexpected report {other:?}"),
        }
    }

    #[test]
    fn dead_letter_file_is_bounded() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("outbound-slack.jsonl");
        let mut q = OutboundQueue::with_path(path, 1, word_chunker);
        for i in 0..(OUTBOUND_DEAD_LETTER_KEEP + 5) {
            let id = q
                .enqueue(
                    OutboundItem::message("C", None, format!("m{i}")),
                    0,
                    None,
                    "x",
                )
                .expect("queued");
            assert!(matches!(
                q.mark_failed(id, 5, 0, None, "x"),
                RetryOutcome::DeadLettered(_)
            ));
        }
        let records = q.dead_letters();
        assert_eq!(records.len(), OUTBOUND_DEAD_LETTER_KEEP);
        assert_eq!(records[0].entry.text, "m5");
    }
}
