//! Process helpers shared by the command-line backends.

use std::time::Duration;

use tokio::process::Command;

/// Maximum attempts when the executable is busy (`ETXTBSY`).
const BUSY_RETRY_ATTEMPTS: u64 = 6;

/// Runs `cmd` to completion, retrying briefly when the executable is busy (`ETXTBSY`).
///
/// On Linux, `execve` fails with `ETXTBSY` while any process still holds the binary open for
/// writing: while a tool is being updated in place, or when another thread forked while the
/// file was open for writing (the inherited descriptor lives until that child execs). The
/// condition clears within milliseconds, so a few short retries are enough.
pub(crate) async fn output_with_busy_retry(
    cmd: &mut Command,
) -> std::io::Result<std::process::Output> {
    let mut attempt = 0;
    loop {
        match cmd.output().await {
            Err(err)
                if err.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && attempt + 1 < BUSY_RETRY_ATTEMPTS =>
            {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(25 * attempt)).await;
            }
            other => return other,
        }
    }
}
