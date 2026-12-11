//! Autonomous Goal-Driven Ralph-Loop (`/goal`) runtime and Shell Quality Gates.
//!
//! When a session has an `Active` [`SessionGoal`], every turn completion runs
//! each configured turn-stage shell quality gate (`sh -c <cmd>` inside the session cwd
//! or worktree, per-gate timeout, default 60s, in its own process group so a timeout
//! stops the whole tree, output capped; inside the bot's container when it is
//! sandboxed, see [`crate::shell_exec`]). Final-stage gates (`.hespa.toml` `[[gates]]`
//! with `stage = "final"`) only run when the agent declares completion. Failed gates
//! auto-enqueue a diagnostic continuation turn (up to `max_turns`) that carries the
//! END of the gate output, where failure summaries live. Completion requires all gates
//! passing AND either a trailing `GOAL_COMPLETE` marker or the `goal_complete` MCP tool.

use std::path::Path;
use std::time::{Duration, Instant};

use hespa_proto::{GateStage, QualityGate, SessionGoal};

use crate::hooks::sha256_hex;
use crate::proc_group;
use crate::shell_exec::ShellExec;

/// Characters of gate output kept per failed gate: the tail, where test runners,
/// compilers and linters print their failure summary.
const MAX_GATE_OUTPUT_CHARS: usize = 4000;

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

/// Selects the gates to run: turn-stage gates always, final-stage gates only when
/// `completing` (the agent declared the work done).
pub fn gates_for_stage(gates: &[QualityGate], completing: bool) -> Vec<QualityGate> {
    gates
        .iter()
        .filter(|g| completing || g.stage == GateStage::Turn)
        .cloned()
        .collect()
}

/// Runs every gate sequentially inside `workspace` with its own timeout, on the host or
/// in the bot's sandbox container depending on `exec`, with `env` (worktree resources).
pub async fn run_quality_gates(
    exec: &ShellExec,
    workspace: &Path,
    gates: &[QualityGate],
    env: &[(String, String)],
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

    for gate in gates {
        let cmd_str = gate.cmd.trim();
        if cmd_str.is_empty() {
            continue;
        }
        let gate_timeout = Duration::from_secs(gate.effective_timeout_secs());
        let cmd = match exec.command(workspace, cmd_str, env) {
            Ok(cmd) => cmd,
            Err(err) => {
                failed_sections.push(format!("Gate `{cmd_str}` FAILED to launch: {err}"));
                continue;
            }
        };

        // Own process group: a timeout stops `cargo`/`rustc` too, not only `sh`.
        match proc_group::run(cmd, proc_group::RunOptions::new(gate_timeout)).await {
            Ok(out) if out.status.success() => {
                passed += 1;
            }
            Ok(out) => {
                let code = proc_group::exit_code_text(&out.status);
                let combined = proc_group::combined_text(&out.stdout, &out.stderr);
                let detail = if combined.is_empty() {
                    format!("exit code {code}")
                } else {
                    format!(
                        "exit code {code}:\n{}",
                        tail_chars(&combined, MAX_GATE_OUTPUT_CHARS)
                    )
                };
                failed_sections.push(format!("Gate `{cmd_str}` FAILED ({detail})"));
            }
            Err(proc_group::RunError::TimedOut { stdout, stderr }) => {
                let combined = proc_group::combined_text(&stdout, &stderr);
                let mut section = format!(
                    "Gate `{cmd_str}` TIMED OUT after {}s (raise `timeout_secs` in `.hespa.toml` `[[gates]]` if it needs longer)",
                    gate_timeout.as_secs()
                );
                if !combined.is_empty() {
                    section.push_str(&format!(
                        ":\n{}",
                        tail_chars(&combined, MAX_GATE_OUTPUT_CHARS)
                    ));
                }
                failed_sections.push(section);
            }
            Err(err) => {
                failed_sections.push(format!("Gate `{cmd_str}` FAILED to launch: {err}"));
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
    let gates = goal.all_gates();
    if !gates.is_empty() {
        out.push_str("Shell quality gates (all must exit 0):\n");
        for gate in &gates {
            let stage = if gate.stage == GateStage::Final {
                " — final: runs when you declare completion"
            } else {
                ""
            };
            out.push_str(&format!("  - `{}`{stage}\n", gate.cmd));
        }
    }
}

/// Keeps the last `max_chars` characters (failure summaries are printed last).
fn tail_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let skipped = total - max_chars;
    let tail: String = text.chars().skip(skipped).collect();
    format!("[… {skipped} earlier characters truncated]\n{tail}")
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
            &[QualityGate::turn("true"), QualityGate::turn("echo ok")],
            &[],
        )
        .await;
        assert!(ok.all_passed);
        assert_eq!(ok.summary, "2/2 gates passed");
        assert!(ok.failure_detail.is_none());

        let fail = run_quality_gates(
            &host,
            tmp.path(),
            &[
                QualityGate::turn("true"),
                QualityGate::turn("echo 'lint failed' >&2; exit 1"),
            ],
            &[],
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

    #[tokio::test]
    async fn gate_failures_keep_the_output_tail_and_honor_timeouts_and_env() {
        let tmp = tempfile::tempdir().unwrap();
        let host = ShellExec::host();
        // 6000 lines of noise, then the summary a test runner prints last.
        let noisy = "i=0; while [ $i -lt 6000 ]; do echo \"ok line $i\"; i=$((i+1)); done; \
                     echo 'test result: FAILED. 1 failed; 41 passed' >&2; exit 101";
        let out = run_quality_gates(&host, tmp.path(), &[QualityGate::turn(noisy)], &[]).await;
        let detail = out.failure_detail.unwrap();
        assert!(
            detail.contains("test result: FAILED. 1 failed; 41 passed"),
            "{detail}"
        );
        assert!(detail.contains("earlier characters truncated"));
        assert!(!detail.contains("ok line 0\n"));

        let slow = QualityGate {
            cmd: "sleep 5".to_owned(),
            timeout_secs: Some(1),
            stage: GateStage::Turn,
        };
        let started = Instant::now();
        let out = run_quality_gates(&host, tmp.path(), &[slow], &[]).await;
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(out.failure_detail.unwrap().contains("TIMED OUT after 1s"));

        let env = [("HESPA_PORT".to_owned(), "20010".to_owned())];
        let out = run_quality_gates(
            &host,
            tmp.path(),
            &[QualityGate::turn("test \"$HESPA_PORT\" = 20010")],
            &env,
        )
        .await;
        assert!(out.all_passed, "{:?}", out.failure_detail);
    }

    /// A timed-out gate stops its whole process tree, not only the `sh` leader.
    #[cfg(unix)]
    #[tokio::test]
    async fn gate_timeout_kills_grandchildren() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("grandchild.pid");
        let gate = QualityGate {
            cmd: format!(
                "sh -c 'sleep 1000' & echo $! > '{}'; echo compiling; wait",
                pid_file.display()
            ),
            timeout_secs: Some(1),
            stage: GateStage::Turn,
        };
        let out = run_quality_gates(&ShellExec::host(), tmp.path(), &[gate], &[]).await;
        let detail = out.failure_detail.unwrap();
        assert!(detail.contains("TIMED OUT after 1s"), "{detail}");
        assert!(detail.contains("compiling"), "{detail}");
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        let mut gone = false;
        for _ in 0..100 {
            if rustix::process::test_kill_process(pid).is_err() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(gone, "gate grandchild survived the timeout");
    }

    #[test]
    fn final_gates_only_run_when_completing() {
        let gates = vec![
            QualityGate::turn("cargo check"),
            QualityGate {
                cmd: "cargo test".to_owned(),
                timeout_secs: Some(900),
                stage: GateStage::Final,
            },
        ];
        assert_eq!(
            gates_for_stage(&gates, false),
            vec![QualityGate::turn("cargo check")]
        );
        assert_eq!(gates_for_stage(&gates, true).len(), 2);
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
        let out =
            run_quality_gates(&exec, tmp.path(), &[QualityGate::turn("cargo test")], &[]).await;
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
        let out = run_quality_gates(&missing, tmp.path(), &[QualityGate::turn("true")], &[]).await;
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
            staged_gates: Vec::new(),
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
