//! Interactive engine prompts: structured questions (`AskUserQuestion`), plan review
//! (`ExitPlanMode`) and "always allow" permission suggestions.
//!
//! Engines surface all three as a `PermissionRequest`; these pure helpers let every
//! client (TUI, Web, CLI, channels) classify and render them identically.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Claude Code tool that asks the user structured multiple-choice questions.
pub const ASK_USER_QUESTION_TOOL: &str = "AskUserQuestion";
/// Claude Code tool that presents a plan for approval and leaves plan mode.
pub const EXIT_PLAN_MODE_TOOL: &str = "ExitPlanMode";

/// Permission suggestion type carrying an ACP agent's "allow always" option:
/// `{"type": "acpPermissionOption", "optionId": "...", "name": "Always Allow"}`.
pub const ACP_PERMISSION_OPTION: &str = "acpPermissionOption";

/// How a client should present a pending `PermissionRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    /// A regular tool permission prompt (allow once / always / deny).
    Permission,
    /// Structured questions answered via `AnswerQuestion`.
    Question,
    /// A plan to approve (`AllowAlways` = approve & auto-accept edits, `AllowOnce` =
    /// approve & review edits manually, `Reject` = keep planning with feedback).
    Plan,
}

impl PromptKind {
    /// Classifies a permission request by its tool name and input.
    pub fn of(tool_name: &str, input: &Value) -> Self {
        match tool_name {
            ASK_USER_QUESTION_TOOL if !parse_questions(input).is_empty() => Self::Question,
            EXIT_PLAN_MODE_TOOL => Self::Plan,
            _ => Self::Permission,
        }
    }
}

/// One selectable option of a [`QuestionSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// One question of an `AskUserQuestion` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct QuestionSpec {
    /// Full question text; also the key of its answer.
    pub question: String,
    /// Short chip label (may be empty).
    #[serde(default)]
    pub header: String,
    /// Choices; empty for an open free-text question.
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
}

/// Separator Claude Code expects between the labels of a multi-select answer.
pub const MULTI_SELECT_SEPARATOR: &str = ", ";

/// Extracts the questions of an `AskUserQuestion` input (`questions[]`). Malformed
/// entries without question text are skipped.
pub fn parse_questions(input: &Value) -> Vec<QuestionSpec> {
    let Some(items) = input.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|q| {
            let question = q.get("question").and_then(Value::as_str)?.trim().to_owned();
            if question.is_empty() {
                return None;
            }
            let header = q
                .get("header")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let options = q
                .get("options")
                .and_then(Value::as_array)
                .map(|opts| {
                    opts.iter()
                        .filter_map(|o| {
                            let label = o.get("label").and_then(Value::as_str)?.to_owned();
                            let description = o
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            Some(QuestionOption { label, description })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let multi_select = q
                .get("multiSelect")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(QuestionSpec {
                question,
                header,
                options,
                multi_select,
            })
        })
        .collect()
}

/// Joins the selected labels of one question into the answer string Claude Code
/// expects (multi-select answers are comma-separated).
pub fn join_answer<S: AsRef<str>>(labels: &[S]) -> String {
    labels
        .iter()
        .map(|s| s.as_ref().trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(MULTI_SELECT_SEPARATOR)
}

/// Resolves one answer for `q`: option numbers (`2`, `1,3`) map to labels, an exact
/// (case-insensitive) option label maps to that label, anything else is free text.
#[must_use]
pub fn resolve_answer(q: &QuestionSpec, raw: &str) -> String {
    let raw = raw.trim();
    if !q.options.is_empty() {
        let tokens: Vec<&str> = raw
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|t| !t.is_empty())
            .collect();
        let numbers: Option<Vec<usize>> = tokens
            .iter()
            .map(|t| {
                t.parse::<usize>()
                    .ok()
                    .filter(|n| (1..=q.options.len()).contains(n))
            })
            .collect();
        if let Some(numbers) = numbers.filter(|n| !n.is_empty())
            && (q.multi_select || numbers.len() == 1)
        {
            let mut labels: Vec<&str> = Vec::new();
            for n in numbers {
                let label = q.options[n - 1].label.as_str();
                if !labels.contains(&label) {
                    labels.push(label);
                }
            }
            return join_answer(&labels);
        }
        if let Some(opt) = q
            .options
            .iter()
            .find(|o| o.label.trim().eq_ignore_ascii_case(raw))
        {
            return opt.label.trim().to_owned();
        }
    }
    raw.to_owned()
}

/// Returns `input` with `answers` (question text -> answer) merged in, the
/// `updatedInput` shape Claude Code reads back for `AskUserQuestion`.
pub fn input_with_answers(input: &Value, answers: &BTreeMap<String, String>) -> Value {
    let mut out = match input {
        Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    let answers_obj: serde_json::Map<String, Value> = answers
        .iter()
        .map(|(q, a)| (q.clone(), Value::String(a.clone())))
        .collect();
    out.insert("answers".to_owned(), Value::Object(answers_obj));
    Value::Object(out)
}

/// Validates submitted answers against the asked questions: every key must be one of
/// the questions and every question needs a non-empty answer.
pub fn validate_answers(
    questions: &[QuestionSpec],
    answers: &BTreeMap<String, String>,
) -> Result<(), String> {
    if let Some(unknown) = answers
        .keys()
        .find(|k| !questions.iter().any(|q| &q.question == *k))
    {
        return Err(format!("unknown question `{unknown}`"));
    }
    if let Some(missing) = questions
        .iter()
        .find(|q| answers.get(&q.question).is_none_or(|a| a.trim().is_empty()))
    {
        return Err(format!("missing answer for `{}`", missing.question));
    }
    Ok(())
}

/// The plan markdown of an `ExitPlanMode` input.
pub fn plan_markdown(input: &Value) -> Option<&str> {
    input
        .get("plan")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Permission suggestion type for engines whose "always allow" is a grant for the rest
/// of the engine session (Codex `acceptForSession`): `{"type": "session", "label": …}`.
pub const SESSION_SUGGESTION_TYPE: &str = "session";

/// Human-readable description of one permission suggestion: Claude Code's `addRules`,
/// `setMode`, `addDirectories` (e.g. `Bash(npm test:*)`), or a `session` grant (its
/// `label`).
pub fn describe_suggestion(suggestion: &Value) -> Option<String> {
    let kind = suggestion.get("type").and_then(Value::as_str)?;
    match kind {
        SESSION_SUGGESTION_TYPE => suggestion
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned),
        "addRules" | "replaceRules" => {
            let rules = suggestion.get("rules").and_then(Value::as_array)?;
            let parts: Vec<String> = rules
                .iter()
                .filter_map(|r| {
                    let tool = r.get("toolName").and_then(Value::as_str)?;
                    Some(match r.get("ruleContent").and_then(Value::as_str) {
                        Some(content) if !content.is_empty() => format!("{tool}({content})"),
                        _ => tool.to_owned(),
                    })
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        "setMode" => {
            let mode = suggestion.get("mode").and_then(Value::as_str)?;
            Some(match mode {
                "acceptEdits" => "auto-accept edits".to_owned(),
                "bypassPermissions" => "bypass permissions".to_owned(),
                other => format!("mode {other}"),
            })
        }
        "addDirectories" => {
            let dirs = suggestion.get("directories").and_then(Value::as_array)?;
            let names: Vec<&str> = dirs.iter().filter_map(Value::as_str).collect();
            (!names.is_empty()).then(|| format!("access to {}", names.join(", ")))
        }
        // An ACP agent's own "allow always" option (`session/request_permission`).
        ACP_PERMISSION_OPTION => {
            let name = suggestion.get("name").and_then(Value::as_str)?.trim();
            (!name.is_empty()).then(|| name.to_owned())
        }
        _ => None,
    }
}

/// Describes everything an "always allow" answer would grant, or `None` when the engine
/// offered no suggestions (then "always" is not available and only "allow once" is).
pub fn describe_suggestions(suggestions: &[Value]) -> Option<String> {
    let parts: Vec<String> = suggestions.iter().filter_map(describe_suggestion).collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask_input() -> Value {
        json!({"questions":[
            {"question":"Which color?","header":"Color","options":[{"label":"Red","description":"Red"},{"label":"Blue","description":"Blue"}],"multiSelect":false},
            {"question":"Which toppings?","header":"Toppings","options":[{"label":"Cheese","description":"Cheese"},{"label":"Ham","description":"Ham"},{"label":"Olives","description":"Olives"}],"multiSelect":true}
        ]})
    }

    #[test]
    fn describes_acp_allow_always_options() {
        let suggestion = serde_json::json!({
            "type": ACP_PERMISSION_OPTION,
            "optionId": "proceed_always",
            "name": "Always Allow"
        });
        assert_eq!(
            describe_suggestions(&[suggestion]).as_deref(),
            Some("Always Allow")
        );
        assert!(
            describe_suggestions(&[serde_json::json!({"type": ACP_PERMISSION_OPTION})]).is_none()
        );
    }

    #[test]
    fn classifies_prompt_kinds() {
        assert_eq!(
            PromptKind::of(ASK_USER_QUESTION_TOOL, &ask_input()),
            PromptKind::Question
        );
        assert_eq!(
            PromptKind::of(ASK_USER_QUESTION_TOOL, &json!({})),
            PromptKind::Permission
        );
        assert_eq!(
            PromptKind::of(EXIT_PLAN_MODE_TOOL, &json!({"plan":"x"})),
            PromptKind::Plan
        );
        assert_eq!(
            PromptKind::of("Bash", &json!({"command":"ls"})),
            PromptKind::Permission
        );
    }

    #[test]
    fn parses_questions_and_merges_answers() {
        let qs = parse_questions(&ask_input());
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[1].header, "Toppings");
        assert!(qs[1].multi_select);
        assert_eq!(qs[1].options.len(), 3);

        let mut answers = BTreeMap::new();
        answers.insert("Which color?".to_owned(), "Red".to_owned());
        answers.insert(
            "Which toppings?".to_owned(),
            join_answer(&["Cheese", "Ham"]),
        );
        assert!(validate_answers(&qs, &answers).is_ok());
        let merged = input_with_answers(&ask_input(), &answers);
        assert_eq!(merged["answers"]["Which toppings?"], "Cheese, Ham");
        assert_eq!(merged["questions"], ask_input()["questions"]);

        assert_eq!(resolve_answer(&qs[0], "2"), "Blue");
        assert_eq!(resolve_answer(&qs[0], "red"), "Red");
        assert_eq!(resolve_answer(&qs[0], "1,2"), "1,2");
        assert_eq!(resolve_answer(&qs[1], "3 1 3"), "Olives, Cheese");
        assert_eq!(resolve_answer(&qs[1], "something else"), "something else");

        answers.remove("Which color?");
        assert!(validate_answers(&qs, &answers).is_err());
        answers.insert("Nope?".to_owned(), "x".to_owned());
        assert!(validate_answers(&qs, &answers).is_err());
    }

    #[test]
    fn describes_recorded_suggestions() {
        let suggestions = vec![
            json!({"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"npm test:*"}],"behavior":"allow","destination":"localSettings"}),
            json!({"type":"addDirectories","directories":["/work/zz"],"destination":"session"}),
            json!({"type":"setMode","mode":"acceptEdits","destination":"session"}),
        ];
        assert_eq!(
            describe_suggestions(&suggestions).as_deref(),
            Some("Bash(npm test:*); access to /work/zz; auto-accept edits")
        );
        assert_eq!(describe_suggestions(&[]), None);
        assert_eq!(
            describe_suggestions(&[
                json!({"type":"session","label":"`make` for the rest of this session"})
            ])
            .as_deref(),
            Some("`make` for the rest of this session")
        );
        assert_eq!(
            describe_suggestions(&[json!({"type":"session","label":" "})]),
            None
        );
        assert_eq!(plan_markdown(&json!({"plan":"  # Plan\n"})), Some("# Plan"));
        assert_eq!(plan_markdown(&json!({})), None);
    }
}
