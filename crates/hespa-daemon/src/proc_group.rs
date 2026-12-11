//! Process-group supervision for daemon-spawned shell commands (quality gates, hooks, job
//! `pre_check_cmd`s, `.hespa.toml` `worktree_setup` steps, evolution `eval_cmd`s, previews).
//!
//! - Every command starts in **its own process group** (Unix), so a timeout, a cancelled
//!   caller or daemon shutdown stops the whole tree (`sh` → `cargo` → `rustc` …), not only
//!   the `sh` leader: `SIGTERM` to the group first, `SIGKILL` after [`KILL_GRACE`].
//! - Processes a command leaves running in its group after it exits are stopped too
//!   (unless the caller opts out, e.g. hooks that fire off background notifications).
//! - Captured stdout/stderr are **capped** per stream: the head and the tail are kept and
//!   a marker records how many bytes were dropped in between, so a chatty gate cannot
//!   balloon daemon memory or the database.
//!
//! Signalling uses `rustix` (safe syscall wrappers); there is no `unsafe` code here.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::io;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

/// Default cap on captured bytes per stream (stdout and stderr each).
pub const DEFAULT_OUTPUT_CAP: usize = 512 * 1024;
/// Time between `SIGTERM` and `SIGKILL` when stopping a process group.
pub const KILL_GRACE: Duration = Duration::from_secs(3);
/// How long output readers may keep draining after the command exited or was killed
/// (a process that escaped the group can hold the pipes open forever).
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// How to run one supervised command.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Wall-clock limit for the whole run (spawn to EOF on both pipes).
    pub timeout: Duration,
    /// Bytes written to stdin, which is then closed. `None` connects stdin to `/dev/null`.
    pub stdin: Option<Vec<u8>>,
    /// Per-stream cap on captured output (head + tail are kept).
    pub output_cap: usize,
    /// Stop processes the command leaves running in its group once it exits.
    pub reap_background: bool,
}

impl RunOptions {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            stdin: None,
            output_cap: DEFAULT_OUTPUT_CAP,
            reap_background: true,
        }
    }

    #[must_use]
    pub fn with_stdin(mut self, data: Vec<u8>) -> Self {
        self.stdin = Some(data);
        self
    }

    #[must_use]
    pub const fn with_output_cap(mut self, cap: usize) -> Self {
        self.output_cap = cap;
        self
    }

    /// Leaves processes the command started in the background running after it exits.
    #[must_use]
    pub const fn keep_background(mut self) -> Self {
        self.reap_background = false;
        self
    }
}

/// Output of a command that ran to completion (any exit status).
#[derive(Debug)]
pub struct RunOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Why a supervised command produced no [`RunOutput`].
#[derive(Debug)]
pub enum RunError {
    /// The command could not be started.
    Spawn(io::Error),
    /// Waiting for the command failed.
    Io(io::Error),
    /// The timeout elapsed; the process group was stopped. Holds the output captured so far.
    TimedOut { stdout: Vec<u8>, stderr: Vec<u8> },
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(err) => write!(f, "failed to start: {err}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::TimedOut { .. } => f.write_str("timed out"),
        }
    }
}

impl std::error::Error for RunError {}

/// Runs `cmd` in its own process group with a timeout and capped output capture.
///
/// stdin/stdout/stderr are configured here (callers' settings are overridden). On timeout
/// the whole group gets `SIGTERM`, then `SIGKILL` after [`KILL_GRACE`]. If the returned
/// future is dropped mid-run, the group is stopped the same way.
pub async fn run(mut cmd: Command, opts: RunOptions) -> Result<RunOutput, RunError> {
    cmd.stdin(if opts.stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = spawn_with_busy_retry(&mut cmd)
        .await
        .map_err(RunError::Spawn)?;
    let mut guard = GroupGuard::new(child.id());

    let stdout_buf = Arc::new(Mutex::new(CappedBuf::new(opts.output_cap)));
    let stderr_buf = Arc::new(Mutex::new(CappedBuf::new(opts.output_cap)));
    let mut readers = [
        spawn_reader(child.stdout.take(), Arc::clone(&stdout_buf)),
        spawn_reader(child.stderr.take(), Arc::clone(&stderr_buf)),
    ];
    let stdin = child.stdin.take();
    let payload = opts.stdin;
    let pgid = guard.pgid;
    let reap_background = opts.reap_background;

    let completed = tokio::time::timeout(opts.timeout, async {
        if let (Some(mut pipe), Some(data)) = (stdin, payload) {
            // The command may exit without reading stdin (broken pipe is fine).
            let _ = pipe.write_all(&data).await;
            let _ = pipe.shutdown().await;
        }
        let status = child.wait().await?;
        if reap_background {
            signal_group(pgid, Sig::Term);
        }
        drain(&mut readers).await;
        Ok::<_, io::Error>(status)
    })
    .await;

    match completed {
        Ok(Ok(status)) => {
            if reap_background {
                // Leftovers that ignored SIGTERM get SIGKILL after the grace period.
                guard.stop_detached_kill_only();
            } else {
                guard.disarm();
            }
            Ok(RunOutput {
                status,
                stdout: take_buf(&stdout_buf),
                stderr: take_buf(&stderr_buf),
            })
        }
        Ok(Err(err)) => {
            terminate_child_group(&mut child, pgid).await;
            guard.disarm();
            Err(RunError::Io(err))
        }
        Err(_) => {
            terminate_child_group(&mut child, pgid).await;
            guard.disarm();
            drain(&mut readers).await;
            Err(RunError::TimedOut {
                stdout: take_buf(&stdout_buf),
                stderr: take_buf(&stderr_buf),
            })
        }
    }
}

/// Lossy UTF-8 of captured output, trimmed.
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

/// stdout and stderr joined by a newline (empty parts skipped), trimmed.
pub fn combined_text(stdout: &[u8], stderr: &[u8]) -> String {
    let out = text(stdout);
    let err = text(stderr);
    match (out.is_empty(), err.is_empty()) {
        (false, false) => format!("{out}\n{err}"),
        (false, true) => out,
        (true, false) => err,
        (true, true) => String::new(),
    }
}

/// The last `max_chars` characters of `s` (char-boundary safe), prefixed with `…` when cut.
pub fn tail_text(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_owned();
    }
    let tail: String = s.chars().skip(count - max_chars).collect();
    format!("…{tail}")
}

/// Exit code as text, or `signal` when the process was killed by one.
pub fn exit_code_text(status: &ExitStatus) -> String {
    status
        .code()
        .map(|c| c.to_string())
        .unwrap_or_else(|| "signal".to_owned())
}

// -----------------------------------------------------------------------------
// Long-running groups (previews) and daemon shutdown
// -----------------------------------------------------------------------------

/// Records a long-running process group (started with `process_group(0)`) so daemon
/// shutdown stops it.
pub fn register_group(pid: Option<u32>) {
    if let Some(pgid) = pid.and_then(|p| i32::try_from(p).ok()) {
        live().insert(pgid);
    }
}

/// Stops a registered process group: `SIGTERM` now, `SIGKILL` after [`KILL_GRACE`] (in
/// the background when a Tokio runtime is available, immediately otherwise).
pub fn stop_group(pid: Option<u32>) {
    let mut guard = GroupGuard::new(pid);
    guard.stop_detached();
}

/// Stops every process group the daemon still supervises (daemon shutdown / restart):
/// `SIGTERM` to all, wait up to [`KILL_GRACE`] for them to exit, then `SIGKILL`.
pub async fn terminate_all() {
    let groups: Vec<i32> = live().drain().collect();
    terminate_groups(&groups).await;
}

async fn terminate_groups(groups: &[i32]) {
    if groups.is_empty() {
        return;
    }
    tracing::info!(count = groups.len(), "stopping supervised process groups");
    for &pgid in groups {
        signal_group(Some(pgid), Sig::Term);
    }
    let deadline = tokio::time::Instant::now() + KILL_GRACE;
    while tokio::time::Instant::now() < deadline && groups.iter().any(|&g| group_alive(g)) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for &pgid in groups {
        signal_group(Some(pgid), Sig::Kill);
    }
}

/// Number of process groups currently supervised (tests, diagnostics).
pub fn live_group_count() -> usize {
    live().len()
}

// -----------------------------------------------------------------------------
// Internals
// -----------------------------------------------------------------------------

fn live() -> MutexGuard<'static, HashSet<i32>> {
    static LIVE: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy)]
enum Sig {
    Term,
    Kill,
}

/// Sends `sig` to process group `pgid`; errors (already gone) are ignored.
#[cfg(unix)]
fn signal_group(pgid: Option<i32>, sig: Sig) {
    let Some(pid) = pgid.and_then(rustix::process::Pid::from_raw) else {
        return;
    };
    let signal = match sig {
        Sig::Term => rustix::process::Signal::TERM,
        Sig::Kill => rustix::process::Signal::KILL,
    };
    let _ = rustix::process::kill_process_group(pid, signal);
}

#[cfg(not(unix))]
fn signal_group(_pgid: Option<i32>, _sig: Sig) {}

#[cfg(unix)]
fn group_alive(pgid: i32) -> bool {
    rustix::process::Pid::from_raw(pgid)
        .is_some_and(|pid| rustix::process::test_kill_process_group(pid).is_ok())
}

#[cfg(not(unix))]
fn group_alive(_pgid: i32) -> bool {
    false
}

/// `SIGTERM` to the group, wait up to [`KILL_GRACE`] for the leader, then `SIGKILL`.
async fn terminate_child_group(child: &mut Child, pgid: Option<i32>) {
    if pgid.is_none() {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return;
    }
    signal_group(pgid, Sig::Term);
    let _ = tokio::time::timeout(KILL_GRACE, child.wait()).await;
    signal_group(pgid, Sig::Kill);
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Stops the group when the run is abandoned (future dropped) and keeps the shutdown
/// registry in sync.
struct GroupGuard {
    pgid: Option<i32>,
    armed: bool,
}

impl GroupGuard {
    fn new(pid: Option<u32>) -> Self {
        let pgid = if cfg!(unix) {
            pid.and_then(|p| i32::try_from(p).ok())
        } else {
            None
        };
        if let Some(pgid) = pgid {
            live().insert(pgid);
        }
        Self { pgid, armed: true }
    }

    fn disarm(&mut self) {
        if let Some(pgid) = self.pgid {
            live().remove(&pgid);
        }
        self.armed = false;
    }

    /// `SIGTERM` now and `SIGKILL` after the grace period.
    fn stop_detached(&mut self) {
        signal_group(self.pgid, Sig::Term);
        self.stop_detached_kill_only();
    }

    /// `SIGKILL` after the grace period (the caller already sent `SIGTERM`).
    fn stop_detached_kill_only(&mut self) {
        let pgid = self.pgid;
        self.disarm();
        if pgid.is_none() {
            return;
        }
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    tokio::time::sleep(KILL_GRACE).await;
                    signal_group(pgid, Sig::Kill);
                });
            }
            Err(_) => signal_group(pgid, Sig::Kill),
        }
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if self.armed {
            self.stop_detached();
        }
    }
}

async fn spawn_with_busy_retry(cmd: &mut Command) -> io::Result<Child> {
    const ATTEMPTS: u64 = 6;
    let mut attempt = 0;
    loop {
        match cmd.spawn() {
            Err(err)
                if err.kind() == io::ErrorKind::ExecutableFileBusy && attempt + 1 < ATTEMPTS =>
            {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(25 * attempt)).await;
            }
            other => return other,
        }
    }
}

fn spawn_reader<R>(pipe: Option<R>, buf: Arc<Mutex<CappedBuf>>) -> Option<JoinHandle<()>>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let mut pipe = pipe?;
    Some(tokio::spawn(async move {
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => lock_buf(&buf).push(chunk.get(..n).unwrap_or_default()),
            }
        }
    }))
}

/// Waits up to [`DRAIN_TIMEOUT`] for both readers to hit EOF, then abandons them.
async fn drain(readers: &mut [Option<JoinHandle<()>>; 2]) {
    let wait_all = async {
        for handle in readers.iter_mut().flatten() {
            let _ = handle.await;
        }
    };
    if tokio::time::timeout(DRAIN_TIMEOUT, wait_all).await.is_err() {
        for handle in readers.iter().flatten() {
            handle.abort();
        }
    }
}

fn lock_buf(buf: &Mutex<CappedBuf>) -> MutexGuard<'_, CappedBuf> {
    buf.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn take_buf(buf: &Mutex<CappedBuf>) -> Vec<u8> {
    let mut guard = lock_buf(buf);
    std::mem::replace(&mut *guard, CappedBuf::new(0)).finish()
}

/// Keeps the first quarter and the last three quarters of `cap` bytes.
#[derive(Debug)]
struct CappedBuf {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    head_cap: usize,
    tail_cap: usize,
    dropped: u64,
}

impl CappedBuf {
    fn new(cap: usize) -> Self {
        let head_cap = cap / 4;
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            head_cap,
            tail_cap: cap - head_cap,
            dropped: 0,
        }
    }

    fn push(&mut self, mut data: &[u8]) {
        if self.head.len() < self.head_cap {
            let n = (self.head_cap - self.head.len()).min(data.len());
            let (front, rest) = data.split_at(n);
            self.head.extend_from_slice(front);
            data = rest;
        }
        if data.is_empty() {
            return;
        }
        if data.len() >= self.tail_cap {
            let skip = data.len() - self.tail_cap;
            self.dropped += (self.tail.len() + skip) as u64;
            self.tail.clear();
            self.tail.extend(data.get(skip..).unwrap_or_default());
            return;
        }
        let overflow = (self.tail.len() + data.len()).saturating_sub(self.tail_cap);
        if overflow > 0 {
            self.tail.drain(..overflow);
            self.dropped += overflow as u64;
        }
        self.tail.extend(data);
    }

    fn finish(self) -> Vec<u8> {
        let mut out = self.head;
        if self.dropped > 0 {
            out.extend_from_slice(
                format!(
                    "\n[... {} bytes of output truncated by hespa ...]\n",
                    self.dropped
                )
                .as_bytes(),
            );
        }
        out.extend(self.tail);
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(script);
        cmd
    }

    #[cfg(unix)]
    fn pid_alive(pid: i32) -> bool {
        rustix::process::Pid::from_raw(pid)
            .is_some_and(|p| rustix::process::test_kill_process(p).is_ok())
    }

    /// Waits until `pid` is gone (killed and reaped by init) or `limit` elapses.
    #[cfg(unix)]
    async fn wait_gone(pid: i32, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        while tokio::time::Instant::now() < deadline {
            if !pid_alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        !pid_alive(pid)
    }

    #[cfg(unix)]
    async fn read_pid(path: &std::path::Path) -> i32 {
        for _ in 0..100 {
            if let Ok(s) = std::fs::read_to_string(path)
                && let Ok(pid) = s.trim().parse()
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("pid file {} never written", path.display());
    }

    #[test]
    fn capped_buf_keeps_head_and_tail_and_marks_truncation() {
        let mut buf = CappedBuf::new(8);
        buf.push(b"ab");
        buf.push(b"cdefgh");
        buf.push(b"ijklmnop");
        let out = String::from_utf8(buf.finish()).unwrap();
        assert!(out.starts_with("ab\n[... 8 bytes"), "{out}");
        assert!(out.ends_with("...]\nklmnop"), "{out}");

        let mut small = CappedBuf::new(64);
        small.push(b"hello");
        assert_eq!(small.finish(), b"hello");
    }

    #[tokio::test]
    async fn captures_output_stdin_and_exit_status() {
        let out = run(
            sh("cat; echo err >&2; exit 3"),
            RunOptions::new(Duration::from_secs(10)).with_stdin(b"payload".to_vec()),
        )
        .await
        .unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(out.stdout, b"payload");
        assert_eq!(text(&out.stderr), "err");
        assert_eq!(combined_text(&out.stdout, &out.stderr), "payload\nerr");
    }

    #[tokio::test]
    async fn chatty_output_is_capped() {
        let out = run(
            sh("i=0; while [ $i -lt 2000 ]; do echo line-$i; i=$((i+1)); done"),
            RunOptions::new(Duration::from_secs(20)).with_output_cap(1024),
        )
        .await
        .unwrap();
        let s = String::from_utf8_lossy(&out.stdout);
        assert!(s.len() < 1200, "{}", s.len());
        assert!(s.starts_with("line-0\n"));
        assert!(s.contains("bytes of output truncated by hespa"));
        assert!(s.trim_end().ends_with("line-1999"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_grandchildren_holding_the_pipes() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("grandchild.pid");
        let script = format!(
            "sleep 1000 & echo $! > '{}'; echo started; wait",
            pid_file.display()
        );
        let started = tokio::time::Instant::now();
        let res = run(sh(&script), RunOptions::new(Duration::from_millis(500))).await;
        let Err(RunError::TimedOut { stdout, .. }) = res else {
            panic!("expected timeout, got {res:?}");
        };
        assert_eq!(text(&stdout), "started");
        // SIGTERM is enough for `sh` + `sleep`: no full grace period wait.
        assert!(started.elapsed() < KILL_GRACE + Duration::from_secs(2));
        let grandchild = read_pid(&pid_file).await;
        assert!(
            wait_gone(grandchild, Duration::from_secs(5)).await,
            "grandchild {grandchild} survived the gate timeout"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn term_ignoring_group_is_killed_after_grace() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("stubborn.pid");
        let script = format!(
            "sh -c 'trap \"\" TERM; echo $$ > \"{}\"; while :; do sleep 1; done' & wait",
            pid_file.display()
        );
        let res = run(sh(&script), RunOptions::new(Duration::from_millis(300))).await;
        assert!(matches!(res, Err(RunError::TimedOut { .. })), "{res:?}");
        let stubborn = read_pid(&pid_file).await;
        assert!(wait_gone(stubborn, Duration::from_secs(5)).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_leftovers_are_reaped_unless_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let reaped = tmp.path().join("reaped.pid");
        let out = run(
            sh(&format!(
                "sleep 1000 >/dev/null 2>&1 & echo $! > '{}'; echo done",
                reaped.display()
            )),
            RunOptions::new(Duration::from_secs(10)),
        )
        .await
        .unwrap();
        assert!(out.status.success());
        let pid = read_pid(&reaped).await;
        assert!(wait_gone(pid, Duration::from_secs(5)).await);

        let kept = tmp.path().join("kept.pid");
        let out = run(
            sh(&format!(
                "sleep 1000 >/dev/null 2>&1 & echo $! > '{}'",
                kept.display()
            )),
            RunOptions::new(Duration::from_secs(10)).keep_background(),
        )
        .await
        .unwrap();
        assert!(out.status.success());
        let pid = read_pid(&kept).await;
        assert!(pid_alive(pid), "kept background process must survive");
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_raw(pid).unwrap(),
            rustix::process::Signal::KILL,
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropped_run_stops_its_group() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("cancelled.pid");
        let script = format!("sleep 1000 & echo $! > '{}'; wait", pid_file.display());
        let fut = run(sh(&script), RunOptions::new(Duration::from_secs(600)));
        let _ = tokio::time::timeout(Duration::from_millis(500), fut).await;
        let pid = read_pid(&pid_file).await;
        assert!(wait_gone(pid, Duration::from_secs(5)).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_stops_registered_groups() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("sleep 1000 & wait")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = cmd.spawn().unwrap();
        let pgid = child.id();
        register_group(pgid);
        let pgid = i32::try_from(pgid.unwrap()).unwrap();
        assert!(live().contains(&pgid));
        // `terminate_all` would also stop groups of tests running in parallel.
        live().remove(&pgid);
        terminate_groups(&[pgid]).await;
        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(!status.success());
    }
}
