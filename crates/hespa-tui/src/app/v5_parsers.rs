//! Parsers for Hespa v0.4 power commands (`/goal`, `/loop`, `/handoff`, `/save`)
//! and inline `@`-ContextRef composer token extraction.

use hespa_proto::{
    ContextRefSuggestion, DEFAULT_GOAL_MAX_TURNS, DEFAULT_LOOP_MAX_TICKS, ExportFormat,
    GoalActionKind, GoalContract, HandoffTarget, LoopActionKind,
};

/// Parsed `/goal ...` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedGoalCommand {
    Set {
        objective: String,
        contract: GoalContract,
        quality_gates: Vec<String>,
        max_turns: u32,
    },
    Action(GoalActionKind),
    GateList,
}

/// Parses the argument portion of `/goal <arg>`.
pub fn parse_goal_command(raw: &str) -> Result<ParsedGoalCommand, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("status") {
        return Ok(ParsedGoalCommand::Action(GoalActionKind::Status));
    }
    if trimmed.eq_ignore_ascii_case("pause") {
        return Ok(ParsedGoalCommand::Action(GoalActionKind::Pause));
    }
    if trimmed.eq_ignore_ascii_case("resume") {
        return Ok(ParsedGoalCommand::Action(GoalActionKind::Resume));
    }
    if trimmed.eq_ignore_ascii_case("clear") || trimmed.eq_ignore_ascii_case("cancel") {
        return Ok(ParsedGoalCommand::Action(GoalActionKind::Clear));
    }

    let mut split = trimmed.splitn(2, char::is_whitespace);
    let head = split.next().unwrap_or("").to_ascii_lowercase();
    let rest = split.next().map_or("", str::trim);

    if head == "add" {
        if rest.is_empty() {
            return Err("Usage: /goal add <subgoal>");
        }
        return Ok(ParsedGoalCommand::Action(GoalActionKind::AddSubgoal {
            text: rest.to_owned(),
        }));
    }

    if head == "gate" {
        let mut gsplit = rest.splitn(2, char::is_whitespace);
        let sub = gsplit.next().unwrap_or("").to_ascii_lowercase();
        let gval = gsplit.next().map_or("", str::trim);
        return match sub.as_str() {
            "" | "list" => Ok(ParsedGoalCommand::GateList),
            "clear" => Ok(ParsedGoalCommand::Action(GoalActionKind::ClearGates)),
            "add" => {
                if gval.is_empty() {
                    Err("Usage: /goal gate add <shell command>")
                } else {
                    Ok(ParsedGoalCommand::Action(GoalActionKind::AddGate {
                        command: gval.to_owned(),
                    }))
                }
            }
            "remove" | "rm" => gval
                .parse::<usize>()
                .map(|index| ParsedGoalCommand::Action(GoalActionKind::RemoveGate { index }))
                .map_err(|_| "Usage: /goal gate remove <index>"),
            _ => Err("Usage: /goal gate add <cmd> | list | clear"),
        };
    }

    // Parse optional `--max-turns N` before clause splitting.
    let (cleaned, max_turns) = extract_u32_flag(trimmed, "--max-turns", DEFAULT_GOAL_MAX_TURNS);
    let (objective, contract, quality_gates) = parse_goal_clauses(&cleaned);
    if objective.is_empty() {
        return Err("Usage: /goal <objective> [verify: ...] [constraints: ...]");
    }
    Ok(ParsedGoalCommand::Set {
        objective,
        contract,
        quality_gates,
        max_turns,
    })
}

fn parse_goal_clauses(input: &str) -> (String, GoalContract, Vec<String>) {
    #[derive(Clone, Copy)]
    enum ClauseKind {
        Verify,
        Constraints,
        Boundaries,
        StopWhen,
        Gate,
    }

    const MARKERS: &[(&str, ClauseKind)] = &[
        ("verify:", ClauseKind::Verify),
        ("verification:", ClauseKind::Verify),
        ("constraints:", ClauseKind::Constraints),
        ("boundaries:", ClauseKind::Boundaries),
        ("stop when:", ClauseKind::StopWhen),
        ("stop_when:", ClauseKind::StopWhen),
        ("gate:", ClauseKind::Gate),
    ];

    let lower = input.to_ascii_lowercase();
    let mut hits: Vec<(usize, usize, ClauseKind)> = Vec::new();

    for &(marker, kind) in MARKERS {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(marker) {
            let abs = search_from + rel;
            let at_boundary = abs == 0
                || input.as_bytes()[abs - 1].is_ascii_whitespace()
                || input.as_bytes()[abs - 1] == b';'
                || input.as_bytes()[abs - 1] == b'|';
            if at_boundary {
                hits.push((abs, abs + marker.len(), kind));
            }
            search_from = abs + marker.len();
        }
    }

    hits.sort_by_key(|(start, _, _)| *start);
    // Drop overlapping hits (e.g. if two markers match at the same index).
    let mut deduped: Vec<(usize, usize, ClauseKind)> = Vec::new();
    for hit in hits {
        if deduped.last().is_none_or(|prev| hit.0 >= prev.1) {
            deduped.push(hit);
        }
    }

    let objective_end = deduped.first().map_or(input.len(), |(s, _, _)| *s);
    let objective = trim_clause(&input[..objective_end]);
    let mut contract = GoalContract::default();
    let mut quality_gates = Vec::new();

    for (idx, &(_, val_start, kind)) in deduped.iter().enumerate() {
        let val_end = deduped
            .get(idx + 1)
            .map_or(input.len(), |(next_start, _, _)| *next_start);
        let value = trim_clause(&input[val_start..val_end]);
        if value.is_empty() {
            continue;
        }
        match kind {
            ClauseKind::Verify => contract.verification = Some(value),
            ClauseKind::Constraints => contract.constraints = Some(value),
            ClauseKind::Boundaries => contract.boundaries = Some(value),
            ClauseKind::StopWhen => contract.stop_when = Some(value),
            ClauseKind::Gate => quality_gates.push(value),
        }
    }

    (objective, contract, quality_gates)
}

fn trim_clause(s: &str) -> String {
    s.trim().trim_end_matches([';', '|']).trim().to_owned()
}

/// Parsed `/loop ...` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedLoopCommand {
    Set {
        prompt: String,
        interval_secs: Option<u64>,
        max_ticks: u32,
    },
    Action(LoopActionKind),
}

/// Parses `/loop [interval] <prompt> [--times N] [--forever]` or `/loop status|pause|resume|stop`.
pub fn parse_loop_command(raw: &str) -> Result<ParsedLoopCommand, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("status") {
        return Ok(ParsedLoopCommand::Action(LoopActionKind::Status));
    }
    if trimmed.eq_ignore_ascii_case("pause") {
        return Ok(ParsedLoopCommand::Action(LoopActionKind::Pause));
    }
    if trimmed.eq_ignore_ascii_case("resume") {
        return Ok(ParsedLoopCommand::Action(LoopActionKind::Resume));
    }
    if trimmed.eq_ignore_ascii_case("stop") || trimmed.eq_ignore_ascii_case("clear") {
        return Ok(ParsedLoopCommand::Action(LoopActionKind::Stop));
    }

    let mut max_ticks = DEFAULT_LOOP_MAX_TICKS;
    let mut tokens: Vec<&str> = Vec::new();
    let mut iter = trimmed.split_whitespace().peekable();
    while let Some(tok) = iter.next() {
        if tok == "--forever" {
            max_ticks = 0;
        } else if tok == "--times" {
            if let Some(next_tok) = iter.next()
                && let Ok(n) = next_tok.parse::<u32>()
            {
                max_ticks = n;
            } else {
                return Err("Usage: /loop [5m] <prompt> [--times N] [--forever]");
            }
        } else if let Some(val) = tok.strip_prefix("--times=") {
            if let Ok(n) = val.parse::<u32>() {
                max_ticks = n;
            } else {
                return Err("Invalid --times value");
            }
        } else {
            tokens.push(tok);
        }
    }

    if tokens.is_empty() {
        return Err("Usage: /loop [5m] <prompt> [--times N] [--forever]");
    }

    let (interval_secs, prompt_tokens) = if let Some(secs) = parse_duration_token(tokens[0]) {
        (Some(secs), &tokens[1..])
    } else {
        (None, &tokens[..])
    };

    let prompt = prompt_tokens.join(" ");
    if prompt.is_empty() {
        return Err("Usage: /loop [5m] <prompt> [--times N] [--forever]");
    }

    Ok(ParsedLoopCommand::Set {
        prompt,
        interval_secs,
        max_ticks,
    })
}

/// Parses a compact duration token like `30s`, `5m`, `2h`, `1d`.
pub fn parse_duration_token(tok: &str) -> Option<u64> {
    let lower = tok.trim().to_ascii_lowercase();
    if lower.len() < 2 {
        return None;
    }
    let (num_str, mult) = if let Some(s) = lower.strip_suffix('s') {
        (s, 1u64)
    } else if let Some(s) = lower.strip_suffix('m') {
        (s, 60u64)
    } else if let Some(s) = lower.strip_suffix('h') {
        (s, 3_600u64)
    } else if let Some(s) = lower.strip_suffix('d') {
        (s, 86_400u64)
    } else {
        return None;
    };
    let n = num_str.parse::<u64>().ok()?;
    (n > 0).then(|| n.saturating_mul(mult))
}

/// Formats seconds cleanly (`45s`, `5m`, `1h 30m`).
pub fn format_compact_duration(secs: u64) -> String {
    if secs >= 3_600 {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h{m}m")
        }
    } else if secs >= 60 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m{s}s")
        }
    } else {
        format!("{secs}s")
    }
}

/// Formats a byte count cleanly (`840 B`, `12.4 KB`, `3.2 MB`).
pub fn format_file_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1_024 {
        format!("{:.1} KB", bytes as f64 / 1_024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Parsed `/handoff <telegram|discord> [chat_id]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHandoffCommand {
    pub target: HandoffTarget,
    pub chat_id: Option<String>,
}

pub fn parse_handoff_command(raw: &str) -> Result<ParsedHandoffCommand, &'static str> {
    let mut parts = raw.split_whitespace();
    let target_str = parts
        .next()
        .ok_or("Usage: /handoff telegram|discord [chat_id]")?;
    let target =
        HandoffTarget::parse_str(target_str).ok_or("Usage: /handoff telegram|discord [chat_id]")?;
    let chat_id = parts.next().map(str::to_owned);
    Ok(ParsedHandoffCommand { target, chat_id })
}

/// Parsed `/save [md|json|html] [filename]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSaveCommand {
    pub format: ExportFormat,
    pub filename: Option<String>,
}

pub fn parse_save_command(raw: &str) -> ParsedSaveCommand {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    match tokens.as_slice() {
        [] => ParsedSaveCommand {
            format: ExportFormat::Markdown,
            filename: None,
        },
        [first] => {
            if let Some(fmt) = parse_explicit_export_format(first) {
                ParsedSaveCommand {
                    format: fmt,
                    filename: None,
                }
            } else {
                ParsedSaveCommand {
                    format: infer_format_from_filename(first),
                    filename: Some((*first).to_owned()),
                }
            }
        }
        [first, second, ..] => {
            if let Some(fmt) = parse_explicit_export_format(first) {
                ParsedSaveCommand {
                    format: fmt,
                    filename: Some((*second).to_owned()),
                }
            } else {
                ParsedSaveCommand {
                    format: infer_format_from_filename(first),
                    filename: Some((*first).to_owned()),
                }
            }
        }
    }
}

fn parse_explicit_export_format(tok: &str) -> Option<ExportFormat> {
    match tok.trim().to_ascii_lowercase().as_str() {
        "md" | "markdown" => Some(ExportFormat::Markdown),
        "json" => Some(ExportFormat::Json),
        "html" | "htm" => Some(ExportFormat::Html),
        _ => None,
    }
}

fn infer_format_from_filename(name: &str) -> ExportFormat {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".json") {
        ExportFormat::Json
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        ExportFormat::Html
    } else {
        ExportFormat::Markdown
    }
}

fn extract_u32_flag(input: &str, flag: &str, default_val: u32) -> (String, u32) {
    let tokens: Vec<&str> = input.split_whitespace().collect();
    let mut out: Vec<&str> = Vec::with_capacity(tokens.len());
    let mut val = default_val;
    let mut i = 0usize;
    let prefix_eq = format!("{flag}=");
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == flag && i + 1 < tokens.len() {
            if let Ok(parsed) = tokens[i + 1].parse::<u32>() {
                val = parsed;
                i += 2;
                continue;
            }
        } else if let Some(rest) = tok.strip_prefix(&prefix_eq)
            && let Ok(parsed) = rest.parse::<u32>()
        {
            val = parsed;
            i += 1;
            continue;
        }
        out.push(tok);
        i += 1;
    }
    (out.join(" "), val)
}

/// Built-in `@`-ContextRef suggestions always offered at the top of the `@` popup.
pub fn builtin_context_refs() -> Vec<ContextRefSuggestion> {
    vec![
        ContextRefSuggestion {
            token: "@diff".to_owned(),
            label: "Unstaged git diff".to_owned(),
            kind: "git".to_owned(),
        },
        ContextRefSuggestion {
            token: "@staged".to_owned(),
            label: "Staged git diff".to_owned(),
            kind: "git".to_owned(),
        },
        ContextRefSuggestion {
            token: "@git:5".to_owned(),
            label: "Last 5 git commits".to_owned(),
            kind: "git".to_owned(),
        },
        ContextRefSuggestion {
            token: "@file:".to_owned(),
            label: "Attach file path (optional :start-end)".to_owned(),
            kind: "file".to_owned(),
        },
        ContextRefSuggestion {
            token: "@folder:".to_owned(),
            label: "List directory tree".to_owned(),
            kind: "folder".to_owned(),
        },
    ]
}

/// Extracts an active `@...` token immediately ending at `cursor` (char-indexed).
/// Returns `(start_char_idx, end_char_idx, token_including_at)`.
pub fn extract_at_ref_token(composer: &str, cursor: usize) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = composer.chars().collect();
    let end = cursor.min(chars.len());
    if end == 0 {
        return None;
    }
    let mut start = end;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    if start == end || chars[start] != '@' {
        return None;
    }
    let token: String = chars[start..end].iter().collect();
    Some((start, end, token))
}
