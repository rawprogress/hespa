//! Interactive engine prompts in chat bridges: structured questions (`AskUserQuestion`),
//! plan review (`ExitPlanMode`) and "always allow" permission prompts.
//!
//! Pure, platform-neutral state, rendering and parsing shared by the Telegram, Discord and
//! Slack bridges. Question and plan buttons carry short payloads (`hq:<token>:<q>:<o>`,
//! `hp:<token>:<a|m|k>`) that fit every platform limit (Telegram 64 bytes `callback_data`,
//! Discord 100 chars `custom_id`, Slack 2,000 chars `value`): the token maps back to the
//! request on the bridge, so neither labels nor question text travel in the payload.
//!
//! Questions also accept a text reply (multi-select questions and free-text "Other"
//! answers have no buttons): a reply to the prompt message, or — while a question is pending
//! in that chat — the next non-command message there. Normal chat is never swallowed when
//! no question (or plan feedback request) is pending in that chat.

use std::collections::{BTreeMap, HashMap};

use hespa_proto::PermissionBehavior;
use hespa_proto::prompts::{QuestionSpec, resolve_answer, validate_answers};
use uuid::Uuid;

use crate::common::truncate_chars;

/// Length of the random per-prompt token embedded in button payloads.
pub(crate) const PROMPT_TOKEN_LEN: usize = 10;

/// Maximum number of interactive prompts tracked per bridge (oldest evicted first).
pub(crate) const MAX_TRACKED_PROMPTS: usize = 256;

/// Maximum characters of user feedback / answers echoed back into an edited prompt message.
const ECHO_MAX_CHARS: usize = 300;

/// Label appended to a prompt that was withdrawn by the engine.
pub(crate) const WITHDRAWN_LABEL: &str = "Withdrawn";

/// Plan review button labels (shared by every bridge; all fit every platform limit).
pub(crate) const PLAN_APPROVE_AUTO_LABEL: &str = "Approve & auto-accept edits";
pub(crate) const PLAN_APPROVE_MANUAL_LABEL: &str = "Approve, review edits manually";
pub(crate) const PLAN_KEEP_PLANNING_LABEL: &str = "Keep planning";

/// Text formatting flavor of a chat platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStyle {
    /// Plain text (Telegram without `parse_mode`, Signal, Email).
    Plain,
    /// Discord markdown.
    Discord,
    /// Slack `mrkdwn`.
    Slack,
    /// CommonMark (`**bold**`, `` `code` ``), e.g. Matrix with an HTML `formatted_body`.
    Markdown,
}

impl TextStyle {
    pub(crate) fn bold(self, s: &str) -> String {
        match self {
            Self::Plain => s.to_owned(),
            Self::Discord | Self::Markdown => format!("**{s}**"),
            Self::Slack => format!("*{s}*"),
        }
    }

    pub(crate) fn code(self, s: &str) -> String {
        match self {
            Self::Plain => s.to_owned(),
            Self::Discord | Self::Slack | Self::Markdown => format!("`{s}`"),
        }
    }

    /// Escapes engine/user supplied text for the platform (Slack control characters).
    pub(crate) fn escape(self, s: &str) -> String {
        match self {
            Self::Plain | Self::Discord | Self::Markdown => s.to_owned(),
            Self::Slack => s
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;"),
        }
    }
}

// ============================================================================
// Button payloads
// ============================================================================

/// Action carried by a question or plan button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptAction {
    /// Pick option `option` (0-based) of question `question` (0-based).
    Choose { question: usize, option: usize },
    /// Plan: approve and auto-accept edits (`AllowAlways`).
    PlanApproveAuto,
    /// Plan: approve and review edits manually (`AllowOnce`).
    PlanApproveManual,
    /// Plan: keep planning; ask for a feedback text reply (`Reject` with feedback).
    PlanKeepPlanning,
}

/// Encodes a button payload (`hq:<token>:<q>:<o>` or `hp:<token>:<a|m|k>`).
#[must_use]
pub(crate) fn encode_prompt_action(token: &str, action: PromptAction) -> String {
    match action {
        PromptAction::Choose { question, option } => format!("hq:{token}:{question}:{option}"),
        PromptAction::PlanApproveAuto => format!("hp:{token}:a"),
        PromptAction::PlanApproveManual => format!("hp:{token}:m"),
        PromptAction::PlanKeepPlanning => format!("hp:{token}:k"),
    }
}

fn is_valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 32 && token.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Decodes a button payload produced by [`encode_prompt_action`] into `(token, action)`.
#[must_use]
pub(crate) fn decode_prompt_action(data: &str) -> Option<(&str, PromptAction)> {
    let mut parts = data.split(':');
    let prefix = parts.next()?;
    let token = parts.next()?;
    if !is_valid_token(token) {
        return None;
    }
    let action = match prefix {
        "hq" => {
            let question = parts.next()?.parse::<usize>().ok()?;
            let option = parts.next()?.parse::<usize>().ok()?;
            PromptAction::Choose { question, option }
        }
        "hp" => match parts.next()? {
            "a" => PromptAction::PlanApproveAuto,
            "m" => PromptAction::PlanApproveManual,
            "k" => PromptAction::PlanKeepPlanning,
            _ => return None,
        },
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((token, action))
}

/// Visual weight of a platform-neutral button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonStyle {
    Primary,
    Secondary,
}

/// Platform-neutral button (label already truncated to the platform limit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptButton {
    pub label: String,
    pub data: String,
    pub style: ButtonStyle,
}

/// Option buttons for the still unanswered single-select questions: one row (group) per
/// question. Multi-select and open questions are answered by text reply only.
#[must_use]
pub(crate) fn question_buttons(
    token: &str,
    questions: &[QuestionSpec],
    answers: &[Option<String>],
    max_label_chars: usize,
) -> Vec<Vec<PromptButton>> {
    let several = questions.len() > 1;
    questions
        .iter()
        .enumerate()
        .filter(|(qi, q)| {
            !q.multi_select && !q.options.is_empty() && answers.get(*qi).is_none_or(Option::is_none)
        })
        .map(|(qi, q)| {
            q.options
                .iter()
                .enumerate()
                .map(|(oi, opt)| {
                    let raw = if several {
                        format!("Q{}: {}", qi + 1, opt.label.trim())
                    } else {
                        opt.label.trim().to_owned()
                    };
                    PromptButton {
                        label: fit_label(&raw, max_label_chars),
                        data: encode_prompt_action(
                            token,
                            PromptAction::Choose {
                                question: qi,
                                option: oi,
                            },
                        ),
                        style: ButtonStyle::Secondary,
                    }
                })
                .collect()
        })
        .collect()
}

/// The three plan review buttons.
#[must_use]
pub(crate) fn plan_buttons(token: &str) -> Vec<PromptButton> {
    vec![
        PromptButton {
            label: PLAN_APPROVE_AUTO_LABEL.to_owned(),
            data: encode_prompt_action(token, PromptAction::PlanApproveAuto),
            style: ButtonStyle::Primary,
        },
        PromptButton {
            label: PLAN_APPROVE_MANUAL_LABEL.to_owned(),
            data: encode_prompt_action(token, PromptAction::PlanApproveManual),
            style: ButtonStyle::Secondary,
        },
        PromptButton {
            label: PLAN_KEEP_PLANNING_LABEL.to_owned(),
            data: encode_prompt_action(token, PromptAction::PlanKeepPlanning),
            style: ButtonStyle::Secondary,
        },
    ]
}

/// Truncates a button label to `max_chars` (including the ellipsis).
#[must_use]
pub(crate) fn fit_label(label: &str, max_chars: usize) -> String {
    let label = label.trim();
    if label.chars().count() <= max_chars {
        return label.to_owned();
    }
    truncate_chars(label, max_chars.saturating_sub(3).max(1))
}

/// "Always allow" button label for a permission prompt with engine suggestions.
///
/// Returns `(button label, optional extra message line)`: the description goes into the
/// label when it fits `max_label_chars`, otherwise into the message text.
#[must_use]
pub(crate) fn always_allow_label(
    description: &str,
    max_label_chars: usize,
    style: TextStyle,
) -> (String, Option<String>) {
    let full = format!("Always allow {description}");
    if full.chars().count() <= max_label_chars {
        return (full, None);
    }
    (
        "Always allow (see above)".to_owned(),
        Some(format!(
            "{} {}",
            style.bold("Always allow:"),
            style.escape(description)
        )),
    )
}

/// Decision label shown on a regular permission prompt.
#[must_use]
pub(crate) fn permission_decision_label(behavior: &PermissionBehavior) -> &'static str {
    match behavior {
        PermissionBehavior::AllowOnce => "Allowed once",
        PermissionBehavior::AllowAlways => "Always allowed",
        PermissionBehavior::Reject { .. } => "Denied",
    }
}

/// Short "Withdrawn" note for a prompt the engine cancelled.
#[must_use]
pub(crate) fn withdrawn_note(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        format!("{WITHDRAWN_LABEL}: the agent no longer needs an answer.")
    } else {
        format!("{WITHDRAWN_LABEL} ({}).", truncate_chars(reason, 120))
    }
}

/// Appends `note` (as a separate paragraph) to `base`, truncating the head of `base` so the
/// whole message stays within `max_chars`.
#[must_use]
pub(crate) fn compose_message(base: &str, note: Option<&str>, max_chars: usize) -> String {
    let base = base.trim_end();
    let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) else {
        return fit_head(base, max_chars).0;
    };
    let note_len = note.chars().count() + 2;
    let budget = max_chars.saturating_sub(note_len).max(1);
    let (head, _) = fit_head(base, budget);
    format!("{head}\n\n{note}")
}

/// Keeps the head of `text` within `max_chars` (cutting at a line break near the end when
/// possible). Returns `(head, truncated)`.
#[must_use]
pub(crate) fn fit_head(text: &str, max_chars: usize) -> (String, bool) {
    let Some((cut, _)) = text.char_indices().nth(max_chars.saturating_sub(3)) else {
        return (text.to_owned(), false);
    };
    if text.chars().count() <= max_chars {
        return (text.to_owned(), false);
    }
    let head = &text[..cut];
    let min_keep = head.len() * 4 / 5;
    let head = match head.rfind('\n') {
        Some(nl) if nl >= min_keep => &head[..nl],
        _ => head,
    };
    (format!("{}...", head.trim_end()), true)
}

// ============================================================================
// Rendering
// ============================================================================

fn question_title(q: &QuestionSpec, index: usize) -> String {
    let header = q.header.trim();
    if header.is_empty() {
        format!("Question {}", index + 1)
    } else {
        header.to_owned()
    }
}

/// Renders the question prompt message (questions, numbered options, how to answer).
#[must_use]
pub(crate) fn render_question_text(questions: &[QuestionSpec], style: TextStyle) -> String {
    render_question_text_with(questions, style, true)
}

/// [`render_question_text`] for platforms with (`buttons`) or without option buttons.
#[must_use]
pub(crate) fn render_question_text_with(
    questions: &[QuestionSpec],
    style: TextStyle,
    buttons: bool,
) -> String {
    let several = questions.len() > 1;
    let mut out = vec![style.bold(if several {
        "The agent has questions"
    } else {
        "The agent has a question"
    })];
    for (qi, q) in questions.iter().enumerate() {
        let mut block = Vec::new();
        let title = style.escape(&question_title(q, qi));
        let heading = if several {
            format!("{}. {}", qi + 1, style.bold(&title))
        } else {
            style.bold(&title)
        };
        block.push(heading);
        block.push(style.escape(q.question.trim()));
        for (oi, opt) in q.options.iter().enumerate() {
            let desc = opt.description.trim();
            let label = style.escape(opt.label.trim());
            if desc.is_empty() || desc == opt.label.trim() {
                block.push(format!("  {}. {label}", oi + 1));
            } else {
                block.push(format!("  {}. {label} - {}", oi + 1, style.escape(desc)));
            }
        }
        if q.multi_select {
            block.push("(Multiple choice: pick one or more.)".to_owned());
        }
        out.push(block.join("\n"));
    }
    out.push(question_instructions(questions, style, buttons));
    out.join("\n\n")
}

fn question_instructions(questions: &[QuestionSpec], style: TextStyle, buttons: bool) -> String {
    let has_buttons = buttons
        && questions
            .iter()
            .any(|q| !q.multi_select && !q.options.is_empty());
    let mut lines = Vec::new();
    if questions.len() == 1 {
        let q = &questions[0];
        if q.options.is_empty() {
            lines.push("Reply with your answer.".to_owned());
        } else if q.multi_select {
            lines.push(format!(
                "Reply with the numbers of your choices (e.g. {}) or with your own answer.",
                style.code("1,3")
            ));
        } else if has_buttons {
            lines.push(format!(
                "Tap an option, or reply with its number (e.g. {}) or with your own answer.",
                style.code("2")
            ));
        } else {
            lines.push(format!(
                "Reply with the number of your choice (e.g. {}) or with your own answer.",
                style.code("2")
            ));
        }
    } else {
        if has_buttons {
            lines.push(
                "Tap an option per question, or reply with one line per question:".to_owned(),
            );
        } else {
            lines.push("Reply with one line per question:".to_owned());
        }
        let example = questions
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let sample = match (q.options.len(), q.multi_select) {
                    (0, _) => "your own answer",
                    (1, _) => "1",
                    (2, true) => "1,2",
                    (_, true) => "1,3",
                    (_, false) => "2",
                };
                format!("{}: {sample}", i + 1)
            })
            .collect::<Vec<_>>()
            .join("\n");
        let example = match style {
            TextStyle::Plain => example,
            TextStyle::Discord | TextStyle::Slack | TextStyle::Markdown => {
                format!("```\n{example}\n```")
            }
        };
        lines.push(example);
        lines.push(if has_buttons {
            "Numbers pick options (several separated by commas for multiple choice); any other text is sent as your own answer. Buttons and text can be mixed."
                .to_owned()
        } else {
            "Numbers pick options (several separated by commas for multiple choice); any other text is sent as your own answer."
                .to_owned()
        });
    }
    lines.push(format!(
        "While this is open, your next message here (or a reply to this message) is taken as the answer; commands starting with {} still work, and {} cancels the turn.",
        style.code("/"),
        style.code("/stop")
    ));
    lines.join("\n")
}

/// Renders the plan review message, keeping the head of the plan within `max_plan_chars`.
#[must_use]
pub(crate) fn render_plan_text(
    plan: Option<&str>,
    style: TextStyle,
    max_plan_chars: usize,
) -> String {
    let mut out = vec![style.bold("Plan ready for review")];
    match plan.map(str::trim).filter(|p| !p.is_empty()) {
        Some(plan) => {
            let total = plan.chars().count();
            let (head, truncated) = fit_head(plan, max_plan_chars);
            out.push(style.escape(&head));
            if truncated {
                out.push(format!(
                    "(Plan truncated: showing the beginning of {total} characters. Open Hespa in the terminal or web app to read all of it.)"
                ));
            }
        }
        None => out.push("(The agent sent no plan text.)".to_owned()),
    }
    out.push(format!(
        "{PLAN_APPROVE_AUTO_LABEL}, {}, or {} and send feedback as a text reply.",
        PLAN_APPROVE_MANUAL_LABEL.to_lowercase(),
        PLAN_KEEP_PLANNING_LABEL.to_lowercase()
    ));
    out.join("\n\n")
}

// ============================================================================
// Text-reply parsing
// ============================================================================

/// Whether a chat message may be taken as a prompt answer: slash commands (bridge or engine
/// commands) and empty messages always keep their normal meaning.
#[must_use]
pub(crate) fn is_answer_candidate(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty() && !text.starts_with('/')
}

/// Splits `"<n>: rest"` (also `"Q<n>: rest"`) into `(n, rest)`.
fn split_numbered_line(line: &str) -> Option<(usize, &str)> {
    let (head, rest) = line.split_once(':')?;
    let head = head.trim();
    let digits = head
        .strip_prefix('Q')
        .or_else(|| head.strip_prefix('q'))
        .unwrap_or(head);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((digits.parse().ok()?, rest.trim()))
}

/// Parses a text reply into `(question index, answer)` pairs.
///
/// - A single question takes the whole text.
/// - Several questions take one `N: answer` line each (unnumbered lines continue the previous
///   answer). Text without any numbered line answers the only still unanswered question.
pub(crate) fn parse_text_answers(
    questions: &[QuestionSpec],
    answered: &[Option<String>],
    text: &str,
) -> Result<Vec<(usize, String)>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("The reply was empty.".to_owned());
    }
    if questions.len() == 1 {
        return Ok(vec![(0, resolve_answer(&questions[0], text))]);
    }
    let unanswered: Vec<usize> = (0..questions.len())
        .filter(|i| answered.get(*i).is_none_or(Option::is_none))
        .collect();
    let mut parsed: Vec<(usize, String)> = Vec::new();
    let mut leading = Vec::new();
    for line in text.lines() {
        if let Some((n, rest)) = split_numbered_line(line) {
            if n == 0 || n > questions.len() {
                return Err(format!(
                    "There is no question {n}; use numbers 1 to {}.",
                    questions.len()
                ));
            }
            parsed.push((n - 1, rest.to_owned()));
        } else if let Some((_, answer)) = parsed.last_mut() {
            if !line.trim().is_empty() {
                if !answer.is_empty() {
                    answer.push('\n');
                }
                answer.push_str(line.trim());
            }
        } else if !line.trim().is_empty() {
            leading.push(line.trim());
        }
    }
    if parsed.is_empty() {
        return match unanswered.as_slice() {
            [only] => Ok(vec![(*only, resolve_answer(&questions[*only], text))]),
            _ => Err(
                "Start each line with the question number, e.g. `1: 2` or `2: your answer`."
                    .to_owned(),
            ),
        };
    }
    if !leading.is_empty() {
        return Err(
            "Start each line with the question number, e.g. `1: 2` or `2: your answer`.".to_owned(),
        );
    }
    let mut out = Vec::new();
    for (qi, raw) in parsed {
        if raw.trim().is_empty() {
            return Err(format!("The answer for question {} is empty.", qi + 1));
        }
        out.push((qi, resolve_answer(&questions[qi], &raw)));
    }
    Ok(out)
}

// ============================================================================
// Prompt state
// ============================================================================

/// State of an interactive prompt awaiting an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PromptBody {
    Question {
        questions: Vec<QuestionSpec>,
        /// Answer per question collected so far (buttons and text replies).
        answers: Vec<Option<String>>,
    },
    Plan {
        /// "Keep planning" was pressed: the next message is the feedback.
        awaiting_feedback: bool,
    },
}

/// Result of applying a button press or text reply to a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PromptUpdate {
    /// Every question is answered: send `AnswerQuestion` with these answers.
    Answered(BTreeMap<String, String>),
    /// Accepted; more answers are needed (message shows the progress).
    Progress,
    /// Plan decided: send `RespondPermission` with this behavior.
    PlanDecision(PermissionBehavior),
    /// "Keep planning": waiting for the feedback text.
    AwaitingFeedback,
    /// The input did not fit the prompt; the hint explains why.
    Invalid(String),
}

/// One interactive prompt (question or plan) tracked by a bridge.
#[derive(Debug, Clone)]
pub(crate) struct PendingPrompt<C> {
    pub session_id: Uuid,
    pub request_id: String,
    pub token: String,
    /// Chat (channel / thread) the prompt was posted to.
    pub chat: C,
    /// Message text as first posted (without progress lines).
    pub base_text: String,
    pub body: PromptBody,
    seq: u64,
}

impl<C> PendingPrompt<C> {
    /// Whether the next plain message in the prompt's chat is taken as input.
    #[must_use]
    pub(crate) fn accepts_text(&self) -> bool {
        match self.body {
            PromptBody::Question { .. } => true,
            PromptBody::Plan { awaiting_feedback } => awaiting_feedback,
        }
    }

    fn complete_answers(&self) -> Option<BTreeMap<String, String>> {
        let PromptBody::Question { questions, answers } = &self.body else {
            return None;
        };
        let map: BTreeMap<String, String> = questions
            .iter()
            .zip(answers)
            .filter_map(|(q, a)| Some((q.question.clone(), a.clone()?)))
            .collect();
        validate_answers(questions, &map).ok().map(|()| map)
    }

    /// Applies a button press.
    pub(crate) fn apply_action(&mut self, action: PromptAction) -> PromptUpdate {
        match (&mut self.body, action) {
            (
                PromptBody::Question { questions, answers },
                PromptAction::Choose { question, option },
            ) => {
                let Some(label) = questions
                    .get(question)
                    .and_then(|q| q.options.get(option))
                    .map(|o| o.label.trim().to_owned())
                    .filter(|l| !l.is_empty())
                else {
                    return PromptUpdate::Invalid("That option no longer exists.".to_owned());
                };
                if let Some(slot) = answers.get_mut(question) {
                    *slot = Some(label);
                }
                self.complete_answers()
                    .map_or(PromptUpdate::Progress, PromptUpdate::Answered)
            }
            (PromptBody::Plan { .. }, PromptAction::PlanApproveAuto) => {
                PromptUpdate::PlanDecision(PermissionBehavior::AllowAlways)
            }
            (PromptBody::Plan { .. }, PromptAction::PlanApproveManual) => {
                PromptUpdate::PlanDecision(PermissionBehavior::AllowOnce)
            }
            (PromptBody::Plan { awaiting_feedback }, PromptAction::PlanKeepPlanning) => {
                *awaiting_feedback = true;
                PromptUpdate::AwaitingFeedback
            }
            _ => PromptUpdate::Invalid("This button does not belong to this prompt.".to_owned()),
        }
    }

    /// Applies a text reply (question answers or plan feedback).
    pub(crate) fn apply_text(&mut self, text: &str) -> PromptUpdate {
        match &mut self.body {
            PromptBody::Question { questions, answers } => {
                match parse_text_answers(questions, answers, text) {
                    Ok(parsed) => {
                        for (qi, answer) in parsed {
                            if let Some(slot) = answers.get_mut(qi) {
                                *slot = Some(answer);
                            }
                        }
                        self.complete_answers()
                            .map_or(PromptUpdate::Progress, PromptUpdate::Answered)
                    }
                    Err(hint) => PromptUpdate::Invalid(hint),
                }
            }
            PromptBody::Plan { .. } => {
                let feedback = text.trim();
                if feedback.is_empty() {
                    return PromptUpdate::Invalid("The feedback was empty.".to_owned());
                }
                PromptUpdate::PlanDecision(PermissionBehavior::Reject {
                    reason: Some(feedback.to_owned()),
                })
            }
        }
    }

    /// Progress / waiting line shown under the prompt while it is still open.
    #[must_use]
    pub(crate) fn status_text(&self, style: TextStyle) -> Option<String> {
        match &self.body {
            PromptBody::Question { questions, answers } => {
                if answers.iter().all(Option::is_none) {
                    return None;
                }
                let mut lines = vec![style.bold("Answers so far:")];
                for (qi, q) in questions.iter().enumerate() {
                    let value = answers.get(qi).and_then(Option::as_deref).map_or_else(
                        || "(waiting)".to_owned(),
                        |a| style.escape(&truncate_chars(a, ECHO_MAX_CHARS)),
                    );
                    lines.push(format!(
                        "{}. {}: {value}",
                        qi + 1,
                        style.escape(&question_title(q, qi))
                    ));
                }
                Some(lines.join("\n"))
            }
            PromptBody::Plan { awaiting_feedback } => awaiting_feedback.then(|| {
                format!(
                    "{} send your feedback as your next message here (or reply to this message).",
                    style.bold("Keep planning:")
                )
            }),
        }
    }

    /// Final note shown once the prompt is answered from this chat.
    #[must_use]
    pub(crate) fn outcome_note(&self, update: &PromptUpdate, style: TextStyle) -> String {
        match (update, &self.body) {
            (PromptUpdate::Answered(map), PromptBody::Question { questions, .. }) => {
                let mut lines = vec![style.bold("Answered:")];
                for (qi, q) in questions.iter().enumerate() {
                    if let Some(a) = map.get(&q.question) {
                        lines.push(format!(
                            "{}: {}",
                            style.escape(&question_title(q, qi)),
                            style.escape(&truncate_chars(a, ECHO_MAX_CHARS))
                        ));
                    }
                }
                lines.join("\n")
            }
            (PromptUpdate::PlanDecision(behavior), _) => plan_decision_note(behavior, style),
            _ => String::new(),
        }
    }
}

/// Note shown on a plan prompt once it is decided.
#[must_use]
pub(crate) fn plan_decision_note(behavior: &PermissionBehavior, style: TextStyle) -> String {
    match behavior {
        PermissionBehavior::AllowAlways => {
            format!("{} approved, auto-accepting edits.", style.bold("Plan"))
        }
        PermissionBehavior::AllowOnce => {
            format!(
                "{} approved, edits are reviewed manually.",
                style.bold("Plan")
            )
        }
        PermissionBehavior::Reject { reason } => {
            match reason.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
                Some(feedback) => format!(
                    "{} Feedback: {}",
                    style.bold("Keep planning."),
                    style.escape(&truncate_chars(feedback, ECHO_MAX_CHARS))
                ),
                None => style.bold("Keep planning."),
            }
        }
    }
}

/// Decision note for a tracked prompt resolved by another client.
#[must_use]
pub(crate) fn remote_decision_note<C>(
    prompt: &PendingPrompt<C>,
    behavior: &PermissionBehavior,
    style: TextStyle,
) -> String {
    match prompt.body {
        PromptBody::Question { .. } => match behavior {
            PermissionBehavior::Reject { .. } => style.bold("Question declined."),
            _ => style.bold("Answered in another Hespa client."),
        },
        PromptBody::Plan { .. } => plan_decision_note(behavior, style),
    }
}

/// Interactive prompts (questions and plans) of one bridge, keyed by request id.
#[derive(Debug)]
pub(crate) struct PromptTracker<C> {
    prompts: HashMap<String, PendingPrompt<C>>,
    tokens: HashMap<String, String>,
    next_seq: u64,
}

impl<C> Default for PromptTracker<C> {
    fn default() -> Self {
        Self {
            prompts: HashMap::new(),
            tokens: HashMap::new(),
            next_seq: 0,
        }
    }
}

impl<C: PartialEq> PromptTracker<C> {
    /// Starts tracking a prompt and returns its button token.
    pub(crate) fn track(
        &mut self,
        session_id: Uuid,
        request_id: &str,
        chat: C,
        base_text: String,
        body: PromptBody,
    ) -> String {
        self.remove(request_id);
        while self.prompts.len() >= MAX_TRACKED_PROMPTS {
            let Some(oldest) = self
                .prompts
                .values()
                .min_by_key(|p| p.seq)
                .map(|p| p.request_id.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
        let token = loop {
            let candidate: String = Uuid::new_v4()
                .simple()
                .to_string()
                .chars()
                .take(PROMPT_TOKEN_LEN)
                .collect();
            if !self.tokens.contains_key(&candidate) {
                break candidate;
            }
        };
        self.next_seq = self.next_seq.saturating_add(1);
        self.tokens.insert(token.clone(), request_id.to_owned());
        self.prompts.insert(
            request_id.to_owned(),
            PendingPrompt {
                session_id,
                request_id: request_id.to_owned(),
                token: token.clone(),
                chat,
                base_text,
                body,
                seq: self.next_seq,
            },
        );
        token
    }

    #[must_use]
    pub(crate) fn get(&self, request_id: &str) -> Option<&PendingPrompt<C>> {
        self.prompts.get(request_id)
    }

    pub(crate) fn get_mut(&mut self, request_id: &str) -> Option<&mut PendingPrompt<C>> {
        self.prompts.get_mut(request_id)
    }

    /// Request id behind a button token.
    #[must_use]
    pub(crate) fn request_for_token(&self, token: &str) -> Option<String> {
        self.tokens.get(token).cloned()
    }

    pub(crate) fn remove(&mut self, request_id: &str) -> Option<PendingPrompt<C>> {
        let prompt = self.prompts.remove(request_id)?;
        self.tokens.remove(&prompt.token);
        Some(prompt)
    }

    /// The prompt a plain text message in `chat` answers: the replied-to prompt when the
    /// message replies to one, otherwise the most recent prompt in `chat` that accepts text.
    #[must_use]
    pub(crate) fn text_target(&self, chat: &C, replied_request: Option<&str>) -> Option<String> {
        if let Some(id) = replied_request
            && self.prompts.get(id).is_some_and(|p| &p.chat == chat)
        {
            return Some(id.to_owned());
        }
        self.prompts
            .values()
            .filter(|p| &p.chat == chat && p.accepts_text())
            .max_by_key(|p| p.seq)
            .map(|p| p.request_id.clone())
    }

    /// The most recent prompt (of any kind) posted to `chat`.
    #[must_use]
    pub(crate) fn latest_in_chat(&self, chat: &C) -> Option<String> {
        self.prompts
            .values()
            .filter(|p| &p.chat == chat)
            .max_by_key(|p| p.seq)
            .map(|p| p.request_id.clone())
    }

    /// Tracked prompts of `session_id` the daemon no longer lists as pending (`pending`
    /// holds the request ids of a fresh `Replay`), e.g. after a daemon restart.
    #[must_use]
    pub(crate) fn stale_for_session(&self, session_id: Uuid, pending: &[&str]) -> Vec<String> {
        self.prompts
            .values()
            .filter(|p| p.session_id == session_id && !pending.contains(&p.request_id.as_str()))
            .map(|p| p.request_id.clone())
            .collect()
    }

    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.prompts.len()
    }
}

/// Session events shared by the bridge prompt tests.
#[cfg(test)]
pub(crate) mod fixtures {
    use hespa_proto::SessionEvent;
    use serde_json::{Value, json};
    use uuid::Uuid;

    fn event(sid: Uuid, seq: i64, payload: Value) -> SessionEvent {
        serde_json::from_value(json!({
            "seq": seq,
            "session_id": sid,
            "ts": "2026-12-09T00:00:00Z",
            "payload": payload,
        }))
        .unwrap_or_else(|err| panic!("fixture event: {err}"))
    }

    fn request(sid: Uuid, seq: i64, request_id: &str, tool: &str, input: Value) -> SessionEvent {
        event(
            sid,
            seq,
            json!({
                "kind": "permission_request",
                "request_id": request_id,
                "tool_use_id": null,
                "tool_name": tool,
                "description": null,
                "input": input,
            }),
        )
    }

    /// `AskUserQuestion` with a single-select ("Which color?": Red/Blue) and a multi-select
    /// ("Which toppings?": Cheese/Ham/Olives) question.
    pub(crate) fn ask_event(sid: Uuid, seq: i64, request_id: &str) -> SessionEvent {
        request(
            sid,
            seq,
            request_id,
            "AskUserQuestion",
            json!({"questions":[
                {"question":"Which color?","header":"Color","options":[{"label":"Red","description":"Warm"},{"label":"Blue","description":"Cool"}],"multiSelect":false},
                {"question":"Which toppings?","header":"Toppings","options":[{"label":"Cheese","description":""},{"label":"Ham","description":""},{"label":"Olives","description":""}],"multiSelect":true}
            ]}),
        )
    }

    /// `ExitPlanMode` with a short plan.
    pub(crate) fn plan_event(sid: Uuid, seq: i64, request_id: &str) -> SessionEvent {
        request(
            sid,
            seq,
            request_id,
            "ExitPlanMode",
            json!({"plan": "# Plan\n1. Write tests\n2. Implement"}),
        )
    }

    /// `Bash` permission request, with a `Bash(npm test:*)` rule suggestion when `always`.
    pub(crate) fn bash_event(sid: Uuid, seq: i64, request_id: &str, always: bool) -> SessionEvent {
        let mut payload = json!({
            "kind": "permission_request",
            "request_id": request_id,
            "tool_use_id": null,
            "tool_name": "Bash",
            "description": "run tests",
            "input": {"command": "npm test"},
        });
        if always {
            payload["suggestions"] = json!([{
                "type": "addRules",
                "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
                "behavior": "allow",
                "destination": "localSettings"
            }]);
        }
        event(sid, seq, payload)
    }

    pub(crate) fn cancelled_event(sid: Uuid, seq: i64, request_id: &str) -> SessionEvent {
        event(
            sid,
            seq,
            json!({"kind": "permission_cancelled", "request_id": request_id, "reason": "interrupted"}),
        )
    }

    pub(crate) fn decision_event(sid: Uuid, seq: i64, request_id: &str) -> SessionEvent {
        event(
            sid,
            seq,
            json!({"kind": "permission_decision", "request_id": request_id, "behavior": {"kind": "allow_once"}}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::prompts::{QuestionOption, parse_questions};
    use serde_json::json;

    fn two_questions() -> Vec<QuestionSpec> {
        parse_questions(&json!({"questions":[
            {"question":"Which color?","header":"Color","options":[{"label":"Red","description":"Warm"},{"label":"Blue","description":"Cool"}],"multiSelect":false},
            {"question":"Which toppings?","header":"Toppings","options":[{"label":"Cheese","description":""},{"label":"Ham","description":""},{"label":"Olives","description":""}],"multiSelect":true}
        ]}))
    }

    fn one_question() -> Vec<QuestionSpec> {
        vec![QuestionSpec {
            question: "Deploy now?".to_owned(),
            header: String::new(),
            options: vec![
                QuestionOption {
                    label: "Yes".to_owned(),
                    description: String::new(),
                },
                QuestionOption {
                    label: "No".to_owned(),
                    description: String::new(),
                },
            ],
            multi_select: false,
        }]
    }

    fn question_prompt(questions: Vec<QuestionSpec>) -> PendingPrompt<i64> {
        let n = questions.len();
        PendingPrompt {
            session_id: Uuid::nil(),
            request_id: "req-1".to_owned(),
            token: "abc123".to_owned(),
            chat: 1,
            base_text: "base".to_owned(),
            body: PromptBody::Question {
                questions,
                answers: vec![None; n],
            },
            seq: 1,
        }
    }

    #[test]
    fn prompt_action_roundtrip_and_limits() {
        let token = "0123456789";
        for action in [
            PromptAction::Choose {
                question: 3,
                option: 24,
            },
            PromptAction::PlanApproveAuto,
            PromptAction::PlanApproveManual,
            PromptAction::PlanKeepPlanning,
        ] {
            let data = encode_prompt_action(token, action);
            assert!(data.len() <= 64, "{data} exceeds Telegram callback_data");
            assert_eq!(decode_prompt_action(&data), Some((token, action)));
        }
        assert_eq!(decode_prompt_action("hq:abc:1"), None);
        assert_eq!(decode_prompt_action("hq:abc:1:x"), None);
        assert_eq!(decode_prompt_action("hp:abc:z"), None);
        assert_eq!(decode_prompt_action("hp::a"), None);
        assert_eq!(decode_prompt_action("hp:a-b:a"), None);
        assert_eq!(decode_prompt_action("hq:abc:1:2:3"), None);
        assert_eq!(decode_prompt_action("perm:once:x:y"), None);
    }

    #[test]
    fn question_buttons_skip_multi_select_and_answered() {
        let qs = two_questions();
        let rows = question_buttons("tok", &qs, &[None, None], 40);
        assert_eq!(rows.len(), 1, "multi-select question has no buttons");
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[0][0].label, "Q1: Red");
        assert_eq!(rows[0][1].data, "hq:tok:0:1");
        let rows = question_buttons("tok", &qs, &[Some("Red".to_owned()), None], 40);
        assert!(rows.is_empty());

        let single = one_question();
        let rows = question_buttons("tok", &single, &[None], 40);
        assert_eq!(rows[0][0].label, "Yes");

        assert_eq!(
            fit_label("A very long option label indeed", 10)
                .chars()
                .count(),
            10
        );
    }

    #[test]
    fn always_label_goes_to_text_when_too_long() {
        let (label, line) = always_allow_label("Bash(npm test:*)", 40, TextStyle::Plain);
        assert_eq!(label, "Always allow Bash(npm test:*)");
        assert!(line.is_none());
        let (label, line) = always_allow_label(
            "Bash(npm test:*); access to /work/some/long/dir",
            40,
            TextStyle::Discord,
        );
        assert_eq!(label, "Always allow (see above)");
        assert_eq!(
            line.as_deref(),
            Some("**Always allow:** Bash(npm test:*); access to /work/some/long/dir")
        );
    }

    #[test]
    fn renders_questions_with_numbers_and_instructions() {
        let text = render_question_text(&two_questions(), TextStyle::Plain);
        assert!(text.contains("1. Color\nWhich color?\n  1. Red - Warm\n  2. Blue - Cool"));
        assert!(text.contains("  3. Olives"));
        assert!(text.contains("(Multiple choice: pick one or more.)"));
        assert!(text.contains("1: 2\n2: 1,3"));
        assert!(text.contains("your next message here"));

        let single = render_question_text(&one_question(), TextStyle::Slack);
        assert!(single.starts_with("*The agent has a question*"));
        assert!(single.contains("*Question 1*\nDeploy now?"));
        assert!(single.contains("Tap an option"));
    }

    #[test]
    fn renders_plan_head_with_truncation_note() {
        let plan = format!("# Plan\n{}", "step\n".repeat(500));
        let text = render_plan_text(Some(&plan), TextStyle::Discord, 200);
        assert!(text.starts_with("**Plan ready for review**\n\n# Plan\nstep"));
        assert!(text.contains("Plan truncated"));
        assert!(text.contains(PLAN_APPROVE_AUTO_LABEL));
        let short = render_plan_text(Some("Do X"), TextStyle::Plain, 200);
        assert!(!short.contains("truncated"));
        assert!(render_plan_text(None, TextStyle::Plain, 200).contains("no plan text"));
    }

    #[test]
    fn compose_message_respects_limit() {
        let base = "x".repeat(5_000);
        let msg = compose_message(&base, Some("Withdrawn (interrupted)."), 2_000);
        assert!(msg.chars().count() <= 2_000);
        assert!(msg.ends_with("\n\nWithdrawn (interrupted)."));
        assert_eq!(compose_message("short", Some("note"), 100), "short\n\nnote");
        assert_eq!(compose_message("short", None, 100), "short");
        assert_eq!(
            withdrawn_note(""),
            "Withdrawn: the agent no longer needs an answer."
        );
    }

    #[test]
    fn resolves_numbers_labels_and_free_text() {
        let qs = two_questions();
        assert_eq!(resolve_answer(&qs[0], "2"), "Blue");
        assert_eq!(resolve_answer(&qs[0], "red"), "Red");
        // Several numbers on a single-select question are kept as free text.
        assert_eq!(resolve_answer(&qs[0], "1,2"), "1,2");
        assert_eq!(resolve_answer(&qs[1], "1, 3"), "Cheese, Olives");
        assert_eq!(resolve_answer(&qs[1], "3 1 3"), "Olives, Cheese");
        assert_eq!(resolve_answer(&qs[1], "Cheese, Ham"), "Cheese, Ham");
        assert_eq!(resolve_answer(&qs[1], "4"), "4");
        assert_eq!(resolve_answer(&qs[0], "Green please"), "Green please");
    }

    #[test]
    fn commands_are_never_answers() {
        assert!(is_answer_candidate("1: 2"));
        assert!(!is_answer_candidate("  /compact"));
        assert!(!is_answer_candidate("/stop"));
        assert!(!is_answer_candidate("   "));
    }

    #[test]
    fn parses_multi_line_text_replies() {
        let qs = two_questions();
        let none = vec![None, None];
        assert_eq!(
            parse_text_answers(&qs, &none, "1: 2\n2: 1,3"),
            Ok(vec![
                (0, "Blue".to_owned()),
                (1, "Cheese, Olives".to_owned())
            ])
        );
        assert_eq!(
            parse_text_answers(&qs, &none, "Q2: Ham\nand pineapple"),
            Ok(vec![(1, "Ham\nand pineapple".to_owned())])
        );
        assert!(parse_text_answers(&qs, &none, "3: x").is_err());
        assert!(parse_text_answers(&qs, &none, "just text").is_err());
        assert!(parse_text_answers(&qs, &none, "1:").is_err());
        // Only one question left: unnumbered text answers it.
        let one_left = vec![Some("Red".to_owned()), None];
        assert_eq!(
            parse_text_answers(&qs, &one_left, "2,3"),
            Ok(vec![(1, "Ham, Olives".to_owned())])
        );
        // A single question takes the whole text, colons included.
        assert_eq!(
            parse_text_answers(&one_question(), &[None], "Note: later"),
            Ok(vec![(0, "Note: later".to_owned())])
        );
    }

    #[test]
    fn accumulates_buttons_and_text_until_complete() {
        let mut prompt = question_prompt(two_questions());
        assert_eq!(
            prompt.apply_action(PromptAction::Choose {
                question: 0,
                option: 1
            }),
            PromptUpdate::Progress
        );
        let status = prompt.status_text(TextStyle::Plain).expect("status");
        assert!(status.contains("1. Color: Blue"));
        assert!(status.contains("2. Toppings: (waiting)"));
        assert!(matches!(
            prompt.apply_action(PromptAction::Choose {
                question: 0,
                option: 9
            }),
            PromptUpdate::Invalid(_)
        ));
        let PromptUpdate::Answered(map) = prompt.apply_text("1,2") else {
            panic!("expected complete answers");
        };
        assert_eq!(map["Which color?"], "Blue");
        assert_eq!(map["Which toppings?"], "Cheese, Ham");
        let note = prompt.outcome_note(&PromptUpdate::Answered(map), TextStyle::Plain);
        assert_eq!(note, "Answered:\nColor: Blue\nToppings: Cheese, Ham");

        let mut single = question_prompt(one_question());
        assert!(matches!(
            single.apply_action(PromptAction::Choose {
                question: 0,
                option: 0
            }),
            PromptUpdate::Answered(ref m) if m["Deploy now?"] == "Yes"
        ));
    }

    #[test]
    fn plan_actions_and_feedback() {
        let mut plan = PendingPrompt {
            session_id: Uuid::nil(),
            request_id: "req-p".to_owned(),
            token: "tok".to_owned(),
            chat: 1_i64,
            base_text: "plan".to_owned(),
            body: PromptBody::Plan {
                awaiting_feedback: false,
            },
            seq: 1,
        };
        assert!(!plan.accepts_text());
        assert_eq!(
            plan.apply_action(PromptAction::PlanApproveAuto),
            PromptUpdate::PlanDecision(PermissionBehavior::AllowAlways)
        );
        assert_eq!(
            plan.apply_action(PromptAction::PlanApproveManual),
            PromptUpdate::PlanDecision(PermissionBehavior::AllowOnce)
        );
        assert_eq!(
            plan.apply_action(PromptAction::PlanKeepPlanning),
            PromptUpdate::AwaitingFeedback
        );
        assert!(plan.accepts_text());
        assert!(plan.status_text(TextStyle::Plain).is_some());
        assert_eq!(
            plan.apply_text("  add tests first "),
            PromptUpdate::PlanDecision(PermissionBehavior::Reject {
                reason: Some("add tests first".to_owned())
            })
        );
        assert!(matches!(
            plan.apply_action(PromptAction::Choose {
                question: 0,
                option: 0
            }),
            PromptUpdate::Invalid(_)
        ));
    }

    #[test]
    fn tracker_targets_only_pending_prompts_in_the_same_chat() {
        let mut tracker: PromptTracker<i64> = PromptTracker::default();
        assert_eq!(tracker.text_target(&1, None), None);
        let plan_token = tracker.track(
            Uuid::nil(),
            "plan-1",
            1,
            "plan".to_owned(),
            PromptBody::Plan {
                awaiting_feedback: false,
            },
        );
        // A plan without "Keep planning" does not swallow chat messages ...
        assert_eq!(tracker.text_target(&1, None), None);
        // ... but a direct reply to it is feedback.
        assert_eq!(
            tracker.text_target(&1, Some("plan-1")).as_deref(),
            Some("plan-1")
        );
        let q_token = tracker.track(
            Uuid::nil(),
            "q-1",
            1,
            "q".to_owned(),
            PromptBody::Question {
                questions: one_question(),
                answers: vec![None],
            },
        );
        assert_ne!(plan_token, q_token);
        assert_eq!(tracker.request_for_token(&q_token).as_deref(), Some("q-1"));
        assert_eq!(tracker.text_target(&1, None).as_deref(), Some("q-1"));
        // Other chats are never affected.
        assert_eq!(tracker.text_target(&2, None), None);
        assert_eq!(tracker.text_target(&2, Some("q-1")), None);
        assert_eq!(tracker.stale_for_session(Uuid::nil(), &["q-1"]), ["plan-1"]);
        assert!(tracker.stale_for_session(Uuid::new_v4(), &[]).is_empty());
        assert!(tracker.remove("q-1").is_some());
        assert_eq!(tracker.request_for_token(&q_token), None);
        assert_eq!(tracker.text_target(&1, None), None);
        assert_eq!(tracker.len(), 1);
    }
}
