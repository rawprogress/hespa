//! CLI side of interactive engine prompts: permission prompts (with "always allow"
//! rules), `AskUserQuestion` questions and `ExitPlanMode` plan reviews, answered either
//! inline while `hespa send` streams a turn or later with `hespa answer`.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Write};

use anyhow::{Result, bail};
use clap::ValueEnum;
use hespa_proto::prompts::{self, PromptKind, QuestionSpec};
use hespa_proto::{ClientFrame, PendingPermission, PermissionBehavior, ServerFrame};
use serde_json::Value;
use uuid::Uuid;

use crate::client::{connect_and_hello, recv_frame, send_frame};

/// Default reason when a plan is sent back without feedback.
const KEEP_PLANNING: &str = "Keep planning: the user rejected the plan.";
/// Reason sent when the user declines to answer a question.
const DECLINED: &str = "The user declined to answer.";

/// How the user resolved a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptReply {
    Respond(PermissionBehavior),
    Answer(BTreeMap<String, String>),
}

impl PromptReply {
    pub fn into_frame(self, session_id: Uuid, request_id: String) -> ClientFrame {
        match self {
            Self::Respond(behavior) => ClientFrame::RespondPermission {
                session_id,
                request_id,
                behavior,
            },
            Self::Answer(answers) => ClientFrame::AnswerQuestion {
                session_id,
                request_id,
                answers,
            },
        }
    }
}

/// `--decision` values of `hespa answer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliDecision {
    /// Permission: allow this call once.
    Allow,
    /// Permission: allow and apply the engine's suggested "always" rules.
    Always,
    /// Permission or question: deny / decline (`--reason` is passed to the engine).
    Deny,
    /// Plan: approve and auto-accept edits.
    ApproveAuto,
    /// Plan: approve and review edits manually.
    ApproveManual,
    /// Plan: keep planning (`--reason` is the feedback).
    KeepPlanning,
}

/// A human-readable block describing a pending prompt.
pub fn render_prompt(
    tool_name: &str,
    description: Option<&str>,
    input: &Value,
    suggestions: &[Value],
) -> String {
    match PromptKind::of(tool_name, input) {
        PromptKind::Question => {
            let mut out = String::from("[question]");
            for (qi, q) in prompts::parse_questions(input).iter().enumerate() {
                out.push_str(&format!("\n{}. {}", qi + 1, question_title(q)));
                if q.multi_select {
                    out.push_str(" (multiple choice)");
                }
                for (oi, opt) in q.options.iter().enumerate() {
                    out.push_str(&format!("\n   {}) {}", oi + 1, opt.label));
                    if !opt.description.trim().is_empty() && opt.description != opt.label {
                        out.push_str(&format!(" — {}", opt.description.trim()));
                    }
                }
            }
            out
        }
        PromptKind::Plan => format!(
            "[plan review]\n{}",
            prompts::plan_markdown(input).unwrap_or("(empty plan)")
        ),
        PromptKind::Permission => {
            let desc = description
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|d| format!(" — {d}"))
                .unwrap_or_default();
            let mut out = format!("[permission] `{tool_name}`{desc}");
            if let Some(always) = prompts::describe_suggestions(suggestions) {
                out.push_str(&format!("\n   always allow would grant: {always}"));
            }
            out
        }
    }
}

fn question_title(q: &QuestionSpec) -> String {
    if q.header.trim().is_empty() {
        q.question.clone()
    } else {
        format!("[{}] {}", q.header.trim(), q.question)
    }
}

/// Reply for `hespa send --auto-approve`: tools and plans are approved once, but nobody
/// is there to answer a question, so it is declined with a reason the model can read.
pub fn auto_reply(tool_name: &str, input: &Value) -> PromptReply {
    match PromptKind::of(tool_name, input) {
        PromptKind::Question => PromptReply::Respond(PermissionBehavior::Reject {
            reason: Some("No user is available to answer (non-interactive --auto-approve run); proceed with your best judgment.".to_owned()),
        }),
        PromptKind::Plan | PromptKind::Permission => {
            PromptReply::Respond(PermissionBehavior::AllowOnce)
        }
    }
}

/// Parses a permission choice (`y`, `a`, `n`); `a` only when an always rule exists.
pub fn parse_permission_choice(choice: &str, has_always: bool) -> Option<PermissionBehavior> {
    match choice.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" | "once" => Some(PermissionBehavior::AllowOnce),
        "a" | "always" if has_always => Some(PermissionBehavior::AllowAlways),
        "n" | "no" | "deny" | "" => Some(PermissionBehavior::Reject {
            reason: Some("Denied via CLI prompt".to_owned()),
        }),
        _ => None,
    }
}

/// Parses a plan choice: `a` approve & auto-accept, `y` approve & review manually,
/// `n` keep planning (feedback is read separately).
pub fn parse_plan_choice(choice: &str) -> Option<CliDecision> {
    match choice.trim().to_ascii_lowercase().as_str() {
        "a" | "auto" => Some(CliDecision::ApproveAuto),
        "y" | "yes" | "manual" => Some(CliDecision::ApproveManual),
        "n" | "no" | "keep" => Some(CliDecision::KeepPlanning),
        _ => None,
    }
}

/// Maps a `--decision` to the reply for a prompt of `kind`.
pub fn decision_reply(
    kind: PromptKind,
    decision: CliDecision,
    reason: Option<String>,
) -> Result<PermissionBehavior> {
    let reason = reason
        .map(|r| r.trim().to_owned())
        .filter(|r| !r.is_empty());
    Ok(match (kind, decision) {
        (PromptKind::Permission, CliDecision::Allow) => PermissionBehavior::AllowOnce,
        (PromptKind::Permission, CliDecision::Always) => PermissionBehavior::AllowAlways,
        (PromptKind::Plan, CliDecision::ApproveAuto) => PermissionBehavior::AllowAlways,
        (PromptKind::Plan, CliDecision::ApproveManual) => PermissionBehavior::AllowOnce,
        (PromptKind::Plan, CliDecision::KeepPlanning | CliDecision::Deny) => {
            PermissionBehavior::Reject {
                reason: Some(reason.unwrap_or_else(|| KEEP_PLANNING.to_owned())),
            }
        }
        (PromptKind::Question, CliDecision::Deny) => PermissionBehavior::Reject {
            reason: Some(reason.unwrap_or_else(|| DECLINED.to_owned())),
        },
        (PromptKind::Permission, CliDecision::Deny) => PermissionBehavior::Reject {
            reason: Some(reason.unwrap_or_else(|| "Denied via CLI".to_owned())),
        },
        (kind, decision) => bail!(
            "--decision {} does not apply to a {} prompt",
            decision
                .to_possible_value()
                .map(|v| v.get_name().to_owned())
                .unwrap_or_default(),
            match kind {
                PromptKind::Permission => "permission",
                PromptKind::Question => "question",
                PromptKind::Plan => "plan",
            }
        ),
    })
}

/// Builds the answers map from `hespa answer` arguments: positional values answer the
/// questions in order, `N=value` answers question N. Values are option numbers
/// (`2`, `1,3`), labels or free text.
pub fn answers_from_args(
    questions: &[QuestionSpec],
    args: &[String],
) -> Result<BTreeMap<String, String>> {
    let mut answers = BTreeMap::new();
    let mut next = 0usize;
    for arg in args {
        let (index, raw) = match arg.split_once('=') {
            Some((n, rest)) if n.trim().parse::<usize>().is_ok() => {
                let n = n.trim().parse::<usize>().unwrap_or(0);
                if n == 0 || n > questions.len() {
                    bail!("question {n} does not exist (1-{})", questions.len());
                }
                (n - 1, rest)
            }
            _ => {
                let i = next;
                next += 1;
                (i, arg.as_str())
            }
        };
        let Some(q) = questions.get(index) else {
            bail!(
                "too many answers: the prompt has {} question(s)",
                questions.len()
            );
        };
        answers.insert(q.question.clone(), prompts::resolve_answer(q, raw));
    }
    prompts::validate_answers(questions, &answers).map_err(anyhow::Error::msg)?;
    Ok(answers)
}

/// Reads one line from stdin (off the async runtime). `None` on EOF.
pub(crate) async fn read_line(prompt: String) -> Option<String> {
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim().to_owned()),
        }
    })
    .await
    .ok()
    .flatten()
}

/// Asks the user on the terminal how to resolve a prompt.
pub async fn ask_interactively(
    tool_name: &str,
    description: Option<&str>,
    input: &Value,
    suggestions: &[Value],
) -> PromptReply {
    eprintln!(
        "\n{}",
        render_prompt(tool_name, description, input, suggestions)
    );
    match PromptKind::of(tool_name, input) {
        PromptKind::Question => {
            let questions = prompts::parse_questions(input);
            let mut answers = BTreeMap::new();
            for (qi, q) in questions.iter().enumerate() {
                let hint = if q.options.is_empty() {
                    "your answer"
                } else if q.multi_select {
                    "numbers like 1,3, or your own text"
                } else {
                    "a number, or your own text"
                };
                let prompt = format!(
                    "Answer {}/{} ({hint}; empty line declines): ",
                    qi + 1,
                    questions.len()
                );
                let Some(raw) = read_line(prompt).await.filter(|l| !l.is_empty()) else {
                    return PromptReply::Respond(PermissionBehavior::Reject {
                        reason: Some(DECLINED.to_owned()),
                    });
                };
                answers.insert(q.question.clone(), prompts::resolve_answer(q, &raw));
            }
            PromptReply::Answer(answers)
        }
        PromptKind::Plan => loop {
            let choice = read_line(
                "Approve [a] & auto-accept edits / [y] & review edits manually / [n] keep planning: "
                    .to_owned(),
            )
            .await
            .unwrap_or_else(|| "n".to_owned());
            match parse_plan_choice(&choice) {
                Some(CliDecision::KeepPlanning) => {
                    let feedback = read_line("Feedback for the plan: ".to_owned())
                        .await
                        .unwrap_or_default();
                    let reason = if feedback.is_empty() {
                        KEEP_PLANNING.to_owned()
                    } else {
                        feedback
                    };
                    return PromptReply::Respond(PermissionBehavior::Reject {
                        reason: Some(reason),
                    });
                }
                Some(CliDecision::ApproveAuto) => {
                    return PromptReply::Respond(PermissionBehavior::AllowAlways);
                }
                Some(_) => return PromptReply::Respond(PermissionBehavior::AllowOnce),
                None => eprintln!("Please type a, y or n."),
            }
        },
        PromptKind::Permission => {
            let always = prompts::describe_suggestions(suggestions);
            let question = match &always {
                Some(rule) => format!("Allow [y] once / [a] always ({rule}) / [n] deny: "),
                None => "Allow [y] once / [n] deny: ".to_owned(),
            };
            loop {
                let choice = read_line(question.clone())
                    .await
                    .unwrap_or_else(|| "n".to_owned());
                match parse_permission_choice(&choice, always.is_some()) {
                    Some(behavior) => return PromptReply::Respond(behavior),
                    None => eprintln!(
                        "Please type y, n{}.",
                        if always.is_some() { " or a" } else { "" }
                    ),
                }
            }
        }
    }
}

/// `hespa answer`: resolves a pending prompt of the referenced session.
pub async fn run_answer(
    url: &str,
    session: &str,
    request: Option<String>,
    answers: &[String],
    decision: Option<CliDecision>,
    reason: Option<String>,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let session_id = crate::resolve::resolve_session(&mut ws, session)
        .await?
        .session
        .id;
    // Subscribing past the end replays no history, only the pending prompts.
    send_frame(
        &mut ws,
        &ClientFrame::Subscribe {
            session_id,
            after_seq: i64::MAX,
            tail: None,
        },
    )
    .await?;
    let pending = loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::Replay {
                pending_permissions,
                ..
            } => break pending_permissions,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    let perm = pick_prompt(pending, request.as_deref())?;
    let kind = PromptKind::of(&perm.tool_name, &perm.input);

    let reply = if let Some(decision) = decision {
        if decision == CliDecision::Always
            && prompts::describe_suggestions(&perm.suggestions).is_none()
        {
            eprintln!("note: the engine offered no always-allow rule; this allows once.");
        }
        PromptReply::Respond(decision_reply(kind, decision, reason)?)
    } else if !answers.is_empty() {
        if kind != PromptKind::Question {
            bail!("answers apply only to questions; use --decision for this prompt");
        }
        PromptReply::Answer(answers_from_args(
            &prompts::parse_questions(&perm.input),
            answers,
        )?)
    } else if io::stdin().is_terminal() {
        ask_interactively(
            &perm.tool_name,
            perm.description.as_deref(),
            &perm.input,
            &perm.suggestions,
        )
        .await
    } else {
        println!(
            "{}",
            render_prompt(
                &perm.tool_name,
                perm.description.as_deref(),
                &perm.input,
                &perm.suggestions
            )
        );
        bail!("pass answers or --decision (stdin is not a terminal)");
    };

    let request_id = perm.request_id.clone();
    send_frame(&mut ws, &reply.into_frame(session_id, request_id.clone())).await?;
    // Frames are handled in order: re-reading the pending prompts after the answer
    // surfaces a rejection (error frame) or confirms the prompt is resolved.
    send_frame(
        &mut ws,
        &ClientFrame::Subscribe {
            session_id,
            after_seq: i64::MAX,
            tail: None,
        },
    )
    .await?;
    let still_pending = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match recv_frame(&mut ws).await? {
                ServerFrame::Error { message, .. } => bail!("{message}"),
                ServerFrame::Replay {
                    pending_permissions,
                    ..
                } => {
                    return Ok(pending_permissions
                        .iter()
                        .any(|p| p.request_id == request_id));
                }
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("no reply from the daemon within 10s"))??;
    if still_pending {
        bail!("the daemon did not resolve prompt `{request_id}`");
    }
    println!("Answered `{}` ({request_id}).", perm.tool_name);
    Ok(())
}

fn pick_prompt(
    pending: Vec<PendingPermission>,
    request: Option<&str>,
) -> Result<PendingPermission> {
    if let Some(request) = request {
        return pending
            .into_iter()
            .find(|p| p.request_id == request)
            .ok_or_else(|| anyhow::anyhow!("prompt `{request}` is not pending"));
    }
    match pending.len() {
        0 => bail!("no pending prompt in this session"),
        1 => pending
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("no pending prompt in this session")),
        _ => {
            let list: Vec<String> = pending
                .iter()
                .map(|p| format!("  {}  {}", p.request_id, p.tool_name))
                .collect();
            bail!(
                "several prompts are pending; pick one with --request:\n{}",
                list.join("\n")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask_input() -> Value {
        json!({"questions":[
            {"question":"Which color?","header":"Color","options":[{"label":"Red","description":"Warm"},{"label":"Blue","description":"Cool"}],"multiSelect":false},
            {"question":"Which toppings?","header":"Toppings","options":[{"label":"Cheese","description":""},{"label":"Ham","description":""},{"label":"Olives","description":""}],"multiSelect":true}
        ]})
    }

    #[test]
    fn answers_from_args_supports_order_indices_labels_and_free_text() {
        let qs = prompts::parse_questions(&ask_input());
        let answers = answers_from_args(&qs, &["2".to_owned(), "1,3".to_owned()]).unwrap();
        assert_eq!(answers["Which color?"], "Blue");
        assert_eq!(answers["Which toppings?"], "Cheese, Olives");

        let answers =
            answers_from_args(&qs, &["2=Ham".to_owned(), "1=purple please".to_owned()]).unwrap();
        assert_eq!(answers["Which color?"], "purple please");
        assert_eq!(answers["Which toppings?"], "Ham");

        assert!(answers_from_args(&qs, &["1".to_owned()]).is_err());
        assert!(answers_from_args(&qs, &["3=x".to_owned()]).is_err());
        assert!(answers_from_args(&qs, &["1".into(), "1".into(), "1".into()]).is_err());
    }

    #[test]
    fn decisions_map_per_prompt_kind() {
        assert_eq!(
            decision_reply(PromptKind::Plan, CliDecision::ApproveAuto, None).unwrap(),
            PermissionBehavior::AllowAlways
        );
        assert_eq!(
            decision_reply(PromptKind::Plan, CliDecision::ApproveManual, None).unwrap(),
            PermissionBehavior::AllowOnce
        );
        assert_eq!(
            decision_reply(
                PromptKind::Plan,
                CliDecision::KeepPlanning,
                Some("tests".into())
            )
            .unwrap(),
            PermissionBehavior::Reject {
                reason: Some("tests".into())
            }
        );
        assert_eq!(
            decision_reply(PromptKind::Plan, CliDecision::KeepPlanning, None).unwrap(),
            PermissionBehavior::Reject {
                reason: Some(KEEP_PLANNING.into())
            }
        );
        assert_eq!(
            decision_reply(PromptKind::Permission, CliDecision::Always, None).unwrap(),
            PermissionBehavior::AllowAlways
        );
        assert!(decision_reply(PromptKind::Permission, CliDecision::ApproveAuto, None).is_err());
        assert!(decision_reply(PromptKind::Question, CliDecision::Allow, None).is_err());
        assert!(matches!(
            decision_reply(PromptKind::Question, CliDecision::Deny, None).unwrap(),
            PermissionBehavior::Reject { .. }
        ));
    }

    #[test]
    fn choices_and_auto_replies() {
        assert_eq!(
            parse_permission_choice("a", true),
            Some(PermissionBehavior::AllowAlways)
        );
        assert_eq!(parse_permission_choice("a", false), None);
        assert_eq!(
            parse_permission_choice("y", false),
            Some(PermissionBehavior::AllowOnce)
        );
        assert_eq!(parse_plan_choice("A"), Some(CliDecision::ApproveAuto));
        assert_eq!(parse_plan_choice("n"), Some(CliDecision::KeepPlanning));
        assert!(matches!(
            auto_reply("AskUserQuestion", &ask_input()),
            PromptReply::Respond(PermissionBehavior::Reject { .. })
        ));
        assert_eq!(
            auto_reply("ExitPlanMode", &json!({"plan": "x"})),
            PromptReply::Respond(PermissionBehavior::AllowOnce)
        );
    }

    #[test]
    fn renders_each_prompt_kind() {
        let q = render_prompt("AskUserQuestion", None, &ask_input(), &[]);
        assert!(q.contains("1. [Color] Which color?"));
        assert!(q.contains("1) Red — Warm"));
        assert!(q.contains("(multiple choice)"));
        let p = render_prompt(
            "ExitPlanMode",
            None,
            &json!({"plan": "# Plan\n- step"}),
            &[],
        );
        assert!(p.starts_with("[plan review]\n# Plan"));
        let suggestions = vec![
            json!({"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"npm test:*"}],"behavior":"allow","destination":"localSettings"}),
        ];
        let b = render_prompt("Bash", Some("Run tests"), &json!({}), &suggestions);
        assert!(b.contains("[permission] `Bash` — Run tests"));
        assert!(b.contains("always allow would grant: Bash(npm test:*)"));
    }
}
