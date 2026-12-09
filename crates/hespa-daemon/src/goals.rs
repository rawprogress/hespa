//! Autonomous Goal-Driven Ralph-Loop (`/goal`) runtime and Shell Quality Gates.
//!
//! When a session has an `Active` [`SessionGoal`], every turn completion runs
//! each configured shell quality gate (`sh -c <cmd>` inside the session cwd or
//! worktree, 60s timeout; inside the bot's container when it is sandboxed, see
//! [`crate::shell_exec`]). Failed gates auto-enqueue a diagnostic continuation
//! turn (up to `max_turns`). Completion requires all gates passing AND either a
//! trailing `GOAL_COMPLETE` marker or the `goal_complete` MCP tool.

use std::path::Path;
use std::time::{Duration, Instant};

use hespa_proto::SessionGoal;
use tokio::time::timeout;

use crate::hooks::sha256_hex;
use crate::shell_exec::ShellExec;

const QUALITY_GATE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_GATE_OUTPUT_CHARS: usize = 2500;

/// Aggregate outcome of running all shell quality gates for a goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRunOutcome {
    pub all_passed: bool,
    pub summary: String,
    pub failure_detail: Option<String>,
    pub duration_ms: u64,
    /// The gates were not run at all (untrusted session or unusable sandbox).
    pub refused: bool,
}

impl GateRunOutcome {
    /// Outcome for gates that were refused before running (`reason` explains why).
    pub fn refused(reason: String) -> Self {
        Self {
            all_passed: false,
            summary: "quality gates refused".to_owned(),
            failure_detail: Some(reason),
            duration_ms: 0,
            refused: true,
        }
    }
}

/// Runs every shell command in `gates` sequentially inside `workspace` with a 60s timeout,
/// on the host or in the bot's sandbox container depending on `exec`.
pub async fn run_quality_gates(
    exec: &ShellExec,
    workspace: &Path,
    gates: &[String],
) -> GateRunOutcome {
    let started = Instant::now();
    if gates.is_empty() {
        return GateRunOutcome {
            all_passed: true,
            summary: "no quality gates configured".to_owned(),
            failure_detail: None,
            duration_ms: 0,
            refused: false,
        };
    }

    let mut passed = 0usize;
    let mut failed_sections: Vec<String> = Vec::new();

    for raw_cmd in gates {
        let cmd_str = raw_cmd.trim();
        if cmd_str.is_empty() {
            continue;
        }
        let mut cmd = match exec.command(workspace, cmd_str, &[]) {
            Ok(cmd) => cmd,
            Err(err) => {
                failed_sections.push(format!("Gate `{cmd_str}` FAILED to launch: {err}"));
                continue;
            }
        };

        match timeout(
            QUALITY_GATE_TIMEOUT,
            hespa_engine::output_with_busy_retry(&mut cmd),
        )
        .await
        {
            Ok(Ok(out)) if out.status.success() => {
                passed += 1;
            }
            Ok(Ok(out)) => {
                let code = out
                    .status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_owned());
                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let mut combined = String::new();
                if !stdout.is_empty() {
                    combined.push_str(&stdout);
                }
                if !stderr.is_empty() {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(&stderr);
                }
                let detail = if combined.is_empty() {
                    format!("exit code {code}")
                } else {
                    format!(
                        "exit code {code}:\n{}",
                        truncate_chars(&combined, MAX_GATE_OUTPUT_CHARS)
                    )
                };
                failed_sections.push(format!("Gate `{cmd_str}` FAILED ({detail})"));
            }
            Ok(Err(err)) => {
                failed_sections.push(format!("Gate `{cmd_str}` FAILED to launch: {err}"));
            }
            Err(_) => {
                failed_sections.push(format!(
                    "Gate `{cmd_str}` TIMED OUT after {}s",
                    QUALITY_GATE_TIMEOUT.as_secs()
                ));
            }
        }
    }

    let total = passed + failed_sections.len();
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
    if failed_sections.is_empty() {
        GateRunOutcome {
            all_passed: true,
            summary: format!("{passed}/{total} gates passed"),
            failure_detail: None,
            duration_ms,
            refused: false,
        }
    } else {
        GateRunOutcome {
            all_passed: false,
            summary: format!(
                "{passed}/{total} gates passed ({} failed)",
                failed_sections.len()
            ),
            failure_detail: Some(failed_sections.join("\n\n")),
            duration_ms,
            refused: false,
        }
    }
}

/// Computes a deterministic hash of a normalized gate failure output for stuck-loop detection.
pub fn hash_gate_failure(detail: &str) -> String {
    let normalized = detail.split_whitespace().collect::<Vec<_>>().join(" ");
    sha256_hex(normalized.as_bytes())
}

/// Builds a strategy-pivot continuation prompt when the exact same gate failure repeats 3+ times.
pub fn build_stuck_pivot_prompt(goal: &SessionGoal, failure_detail: &str, streak: u32) -> String {
    format!(
        "[Goal Mode — Stuck-Loop Pivot (turn {}/{})]\n\
         Objective: {}\n\n\
         WARNING: The exact same quality gate failure has repeated {streak} times in a row:\n\
         {failure_detail}\n\n\
         STOP repeating the same incremental patch. Step back:\n\
         1. Run `git diff` and re-read the exact failing test/compiler output from scratch.\n\
         2. Question your current assumption about the root cause.\n\
         3. Try a genuinely different architectural or implementation approach to resolve the root cause cleanly.\n\
         When verified complete, call `goal_complete` or end with `GOAL_COMPLETE`.",
        goal.turns_used + 1,
        goal.max_turns,
        goal.objective,
    )
}

/// Returns `true` when the assistant reply explicitly ends with `GOAL_COMPLETE`.
pub fn has_goal_complete_marker(reply_text: &str) -> bool {
    let trimmed = reply_text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let last_line = trimmed
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or_default();
    let cleaned_line = last_line.trim_matches(|c: char| matches!(c, '`' | '*' | '_' | '.' | '!'));
    cleaned_line == "GOAL_COMPLETE" || cleaned_line.ends_with("GOAL_COMPLETE")
}

/// Builds the initial prompt dispatched when a user sets a new `/goal`.
pub fn build_initial_goal_prompt(goal: &SessionGoal) -> String {
    let mut out = format!(
        "[Goal Mode Active — turn 1/{}]\nObjective: {}\n",
        goal.max_turns, goal.objective
    );
    append_contract_and_gates(&mut out, goal);
    out.push_str(
        "\nWork autonomously toward this objective. When verified complete, either call the \
         `goal_complete` MCP tool or end your final message with `GOAL_COMPLETE` on the last line.",
    );
    out
}

/// Builds an autonomous continuation prompt after a turn ends without achieving the goal.
pub fn build_continuation_prompt(goal: &SessionGoal, gate_failure: Option<&str>) -> String {
    let next_turn = goal.turns_used.saturating_add(1);
    let mut out = format!(
        "[Goal Auto-Continue — turn {next_turn}/{}]\nObjective: {}\n",
        goal.max_turns, goal.objective
    );
    append_contract_and_gates(&mut out, goal);
    if let Some(failure) = gate_failure {
        out.push_str("\n[Quality Gate Failure — fix before completing]\n");
        out.push_str(failure);
        out.push('\n');
    } else {
        out.push_str(
            "\nContinue working toward the objective. When all requirements and quality gates pass, \
             call `goal_complete` or end your final message with `GOAL_COMPLETE`.",
        );
    }
    out
}

fn append_contract_and_gates(out: &mut String, goal: &SessionGoal) {
    if let Some(ref v) = goal.contract.verification
        && !v.trim().is_empty()
    {
        out.push_str(&format!("Verification: {}\n", v.trim()));
    }
    if let Some(ref c) = goal.contract.constraints
        && !c.trim().is_empty()
    {
        out.push_str(&format!("Constraints: {}\n", c.trim()));
    }
    if let Some(ref b) = goal.contract.boundaries
        && !b.trim().is_empty()
    {
        out.push_str(&format!("Boundaries: {}\n", b.trim()));
    }
    if let Some(ref s) = goal.contract.stop_when
        && !s.trim().is_empty()
    {
        out.push_str(&format!("Stop when: {}\n", s.trim()));
    }
    if !goal.subgoals.is_empty() {
        out.push_str("Subgoals:\n");
        for (idx, sg) in goal.subgoals.iter().enumerate() {
            out.push_str(&format!("  {}. {sg}\n", idx + 1));
        }
    }
    if !goal.quality_gates.is_empty() {
        out.push_str("Shell quality gates (all must exit 0):\n");
        for gate in &goal.quality_gates {
            out.push_str(&format!("  - `{gate}`\n"));
        }
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n… [truncated]");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_complete_marker_detection() {
        assert!(has_goal_complete_marker("All tests pass.\nGOAL_COMPLETE"));
        assert!(has_goal_complete_marker("Done! `GOAL_COMPLETE`"));
        assert!(!has_goal_complete_marker(
            "GOAL_COMPLETE is not yet reached."
        ));
        assert!(!has_goal_complete_marker("Still working on step 2."));
    }

    #[tokio::test]
    async fn quality_gates_pass_and_report_failures_cleanly() {
        let tmp = tempfile::tempdir().unwrap();

        let host = ShellExec::host();
        let ok = run_quality_gates(
            &host,
            tmp.path(),
            &["true".to_owned(), "echo ok".to_owned()],
        )
        .await;
        assert!(ok.all_passed);
        assert_eq!(ok.summary, "2/2 gates passed");
        assert!(ok.failure_detail.is_none());

        let fail = run_quality_gates(
            &host,
            tmp.path(),
            &[
                "true".to_owned(),
                "echo 'lint failed' >&2; exit 1".to_owned(),
            ],
        )
        .await;
        assert!(!fail.all_passed);
        assert!(fail.summary.contains("1/2 gates passed"));
        assert!(
            fail.failure_detail
                .as_deref()
                .unwrap()
                .contains("lint failed")
        );
        assert!(ok.duration_ms < 5_000);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sandboxed_quality_gates_run_through_container_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        // Fake runtime prints its argv and exits 1 so the argv lands in the failure detail.
        let runtime = crate::shell_exec::tests::fake_runtime(tmp.path(), 1);
        let exec = ShellExec::from_sandbox(hespa_engine::sandbox::SandboxSpec {
            mode: hespa_proto::SandboxMode::Podman,
            image: Some("ghcr.io/example/dev:1".to_owned()),
            network_none: false,
        })
        .with_runtime(&runtime);
        let out = run_quality_gates(&exec, tmp.path(), &["cargo test".to_owned()]).await;
        assert!(!out.all_passed);
        assert!(!out.refused);
        let detail = out.failure_detail.unwrap_or_default();
        let ws = tmp.path().to_string_lossy().into_owned();
        for needle in [
            "--cap-drop\nALL".to_owned(),
            "--security-opt\nno-new-privileges".to_owned(),
            format!("-v\n{ws}:{ws}\n-w\n{ws}"),
            "ghcr.io/example/dev:1\nsh\n-c\ncargo test".to_owned(),
        ] {
            assert!(detail.contains(&needle), "missing {needle:?} in {detail}");
        }

        let missing = ShellExec::from_sandbox(hespa_engine::sandbox::SandboxSpec {
            mode: hespa_proto::SandboxMode::Docker,
            image: None,
            network_none: true,
        })
        .with_runtime("definitely-missing-hespa-container-runtime-xyz");
        let out = run_quality_gates(&missing, tmp.path(), &["true".to_owned()]).await;
        assert!(!out.all_passed, "missing runtime must fail closed");
        assert!(
            out.failure_detail
                .unwrap_or_default()
                .contains("fail-closed")
        );
    }

    #[test]
    fn stuck_failure_hashing_and_pivot_prompt_work() {
        let h1 = hash_gate_failure("error[E0308]: mismatched types\n  at src/main.rs:42");
        let h2 = hash_gate_failure("  error[E0308]:   mismatched types\n at src/main.rs:42 ");
        let h3 = hash_gate_failure("error[E0599]: no method named foo");
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);

        let now = chrono::Utc::now();
        let goal = SessionGoal {
            id: uuid::Uuid::new_v4(),
            session_id: uuid::Uuid::new_v4(),
            objective: "Ship auth middleware".to_owned(),
            contract: hespa_proto::GoalContract::default(),
            subgoals: Vec::new(),
            quality_gates: vec!["cargo test".to_owned()],
            status: hespa_proto::GoalStatus::Active,
            turns_used: 3,
            max_turns: 20,
            last_gate_summary: None,
            created_at: now,
            updated_at: now,
        };
        let pivot =
            build_stuck_pivot_prompt(&goal, "cargo test failed: assertion left != right", 3);
        assert!(pivot.contains("3 times in a row"));
        assert!(pivot.contains("assertion left != right"));
        assert!(pivot.contains("STOP repeating the same incremental patch"));
    }
}
