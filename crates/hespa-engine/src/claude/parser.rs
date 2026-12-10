//! Deterministic, zero-I/O parser for Claude Code `stream-json` stdout lines.
//!
//! Tested directly against recorded `claude 2.1.336` / `2.1.340` transcripts so
//! protocol drift is caught before a pinned CLI version is ever bumped.

use hespa_proto::{
    BackgroundTaskInfo, ContextUsage, EventPayload, RateLimitStatus, SlashCommandInfo, TaskUsage,
    TurnUsage,
};
use serde_json::Value;

use crate::util::str_field;

/// Parses a single JSONL line emitted by `claude -p --output-format stream-json --verbose`.
///
/// Unknown event types are ignored safely (returning an empty `Vec`) so minor
/// telemetry or UI-hint additions in Claude Code never crash a session.
pub fn parse_stream_line(line: &str) -> Result<Vec<EventPayload>, serde_json::Error> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let val: Value = serde_json::from_str(trimmed)?;
    Ok(parse_stream_value(&val))
}

/// Extracts rich slash-command metadata from a `control_response` (`initialize`) line.
pub fn parse_initialize_commands(line: &str) -> Vec<SlashCommandInfo> {
    let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    if val.get("type").and_then(Value::as_str) != Some("control_response") {
        return Vec::new();
    }
    let Some(arr) = val
        .get("response")
        .and_then(|r| r.get("response"))
        .and_then(|r| r.get("commands"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = normalize_command_name(&str_field(item, "name")?)?;
            let description = str_field(item, "menuDescription")
                .or_else(|| str_field(item, "description"))
                .unwrap_or_default();
            let argument_hint = str_field(item, "argumentHint")
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            Some(SlashCommandInfo {
                name,
                description: compact_description(&description),
                argument_hint,
            })
        })
        .collect()
}

/// Merges rich slash-command metadata from `initialize` with the raw command list
/// emitted by `system/init`, preserving descriptions/argument hints and deduplicating
/// names (case-insensitively, ignoring any leading `/`).
pub fn merge_slash_commands(
    init_commands: &[SlashCommandInfo],
    raw_commands: &[SlashCommandInfo],
) -> Vec<SlashCommandInfo> {
    let mut merged: Vec<SlashCommandInfo> =
        Vec::with_capacity(init_commands.len() + raw_commands.len());

    for cmd in init_commands.iter().chain(raw_commands.iter()) {
        let Some(clean_name) = normalize_command_name(&cmd.name) else {
            continue;
        };
        if merged
            .iter()
            .any(|existing| existing.name.eq_ignore_ascii_case(&clean_name))
        {
            continue;
        }
        merged.push(SlashCommandInfo {
            name: clean_name,
            description: cmd.description.clone(),
            argument_hint: cmd.argument_hint.clone(),
        });
    }

    merged
}

fn normalize_command_name(raw: &str) -> Option<String> {
    let clean = raw.trim().trim_start_matches('/').trim();
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_owned())
    }
}

fn compact_description(desc: &str) -> String {
    let first = desc.lines().next().unwrap_or("").trim();
    let short: String = first.chars().take(60).collect();
    if first.chars().count() > 60 {
        format!("{short}…")
    } else {
        short
    }
}

/// Parses an already-deserialized JSON object from Claude Code's stream.
pub fn parse_stream_value(val: &Value) -> Vec<EventPayload> {
    let Some(kind) = val.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    // Messages produced *inside* a subagent (Claude Code `Agent` tool) carry the id of the
    // spawning `Agent` tool call. They are nested, never part of the main timeline.
    if let Some(parent_tool_use_id) = parent_tool_use_id(val) {
        return match kind {
            "assistant" => wrap_subagent(&parent_tool_use_id, parse_assistant(val)),
            // Only tool results are surfaced: the subagent's first `user` message is its
            // prompt (plain text) and must never appear as a user message.
            "user" => wrap_subagent(&parent_tool_use_id, parse_user(val)),
            // Partial deltas are main-thread only today; ignore defensively so subagent
            // text can never leak into the streamed main reply.
            _ => Vec::new(),
        };
    }

    match kind {
        "system" => parse_system(val),
        "stream_event" => parse_stream_event(val),
        "assistant" => parse_assistant(val),
        "user" => parse_user(val),
        "control_request" => parse_control_request(val),
        "control_cancel_request" => parse_control_cancel_request(val),
        "rate_limit_event" => parse_rate_limit(val),
        "result" => parse_result(val),
        _ => Vec::new(),
    }
}

fn parse_system(val: &Value) -> Vec<EventPayload> {
    let subtype = val.get("subtype").and_then(Value::as_str).unwrap_or("");
    match subtype {
        "init" => {
            let model = str_field(val, "model").unwrap_or_default();
            let claude_code_version = str_field(val, "claude_code_version").unwrap_or_default();
            let permission_mode = str_field(val, "permissionMode").unwrap_or_default();
            let api_key_source = str_field(val, "apiKeySource").unwrap_or_default();
            let tools = val
                .get("tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let mut mcp_notices: Vec<EventPayload> = Vec::new();
            let mcp_servers = val
                .get("mcp_servers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            if let Some(name) = item.as_str() {
                                return Some(name.to_owned());
                            }
                            let name = str_field(item, "name")?;
                            if name.eq_ignore_ascii_case("hespa")
                                && let Some(status) = str_field(item, "status")
                            {
                                let normalized = status.trim().to_ascii_lowercase();
                                if !normalized.is_empty()
                                    && !matches!(normalized.as_str(), "connected" | "ok" | "ready")
                                {
                                    let detail = str_field(item, "error")
                                        .or_else(|| str_field(item, "message"))
                                        .filter(|s| !s.trim().is_empty());
                                    let message = match detail {
                                        Some(detail) => format!(
                                            "Warning: Hespa MCP server `{name}` reported status `{status}` ({detail}). Hespa tools may be unavailable in this session."
                                        ),
                                        None => format!(
                                            "Warning: Hespa MCP server `{name}` reported status `{status}`. Hespa tools may be unavailable in this session."
                                        ),
                                    };
                                    mcp_notices.push(EventPayload::SystemNotice { message });
                                }
                            }
                            Some(name)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let slash_commands = val
                .get("slash_commands")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            if let Some(name) = item.as_str().and_then(normalize_command_name) {
                                return Some(SlashCommandInfo {
                                    name,
                                    description: String::new(),
                                    argument_hint: String::new(),
                                });
                            }
                            let name =
                                str_field(item, "name").and_then(|n| normalize_command_name(&n))?;
                            let description = str_field(item, "menuDescription")
                                .or_else(|| str_field(item, "description"))
                                .map(|d| compact_description(&d))
                                .unwrap_or_default();
                            let argument_hint = str_field(item, "argumentHint")
                                .map(|s| s.trim().to_owned())
                                .unwrap_or_default();
                            Some(SlashCommandInfo {
                                name,
                                description,
                                argument_hint,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut events = vec![EventPayload::SessionInit {
                model,
                claude_code_version,
                permission_mode,
                api_key_source,
                tools,
                mcp_servers,
                slash_commands,
            }];
            events.extend(mcp_notices);
            events
        }
        "compact_boundary" => {
            let meta = val
                .get("compact_metadata")
                .or_else(|| val.get("compactMetadata"));
            let field = |keys: &[&str]| {
                meta.and_then(|m| keys.iter().find_map(|k| m.get(*k).and_then(Value::as_u64)))
            };
            vec![EventPayload::ContextCompacted {
                trigger: meta
                    .and_then(|m| first_str(m, &["trigger"]))
                    .unwrap_or_else(|| "auto".to_owned()),
                pre_tokens: field(&["pre_tokens", "preTokens"]),
                post_tokens: field(&["post_tokens", "postTokens"]),
            }]
        }
        "task_started" => parse_task_started(val).into_iter().collect(),
        "task_progress" => parse_task_progress(val).into_iter().collect(),
        "task_notification" => parse_task_notification(val).into_iter().collect(),
        // `task_updated` carries a status patch (`{"status":"completed","end_time":…}`) and is
        // always followed by a `task_notification` with the full outcome, which is what
        // becomes `TaskFinished`. Ignored to emit exactly one finish event per task.
        "task_updated" => Vec::new(),
        "background_tasks_changed" => {
            let task_list = val
                .get("tasks")
                .or_else(|| val.get("background_tasks"))
                .or_else(|| val.get("backgroundTasks"))
                .and_then(Value::as_array);
            let active_count = val
                .get("active_count")
                .or_else(|| val.get("activeCount"))
                .or_else(|| val.get("count"))
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .or_else(|| task_list.and_then(|a| u32::try_from(a.len()).ok()))
                .unwrap_or(0);
            let tasks = task_list
                .map(|arr| arr.iter().filter_map(parse_background_task).collect())
                .unwrap_or_default();
            vec![EventPayload::BackgroundTasksChanged {
                active_count,
                tasks,
            }]
        }
        _ => Vec::new(),
    }
}

/// Non-empty `parent_tool_use_id` of a subagent message, if any.
fn parent_tool_use_id(val: &Value) -> Option<String> {
    str_field(val, "parent_tool_use_id").filter(|s| !s.trim().is_empty())
}

fn wrap_subagent(parent_tool_use_id: &str, events: Vec<EventPayload>) -> Vec<EventPayload> {
    events
        .into_iter()
        .map(|event| EventPayload::SubagentActivity {
            parent_tool_use_id: parent_tool_use_id.to_owned(),
            event: Box::new(event),
        })
        .collect()
}

/// First non-blank string among `keys` (snake_case first, camelCase fallbacks).
fn first_str(val: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| str_field(val, k))
        .filter(|s| !s.trim().is_empty())
}

fn task_id(val: &Value) -> Option<String> {
    first_str(val, &["task_id", "taskId"])
}

fn task_tool_use_id(val: &Value) -> Option<String> {
    first_str(val, &["tool_use_id", "toolUseId"])
}

fn task_description(val: &Value) -> String {
    first_str(val, &["description"]).unwrap_or_default()
}

fn parse_task_usage(val: &Value) -> TaskUsage {
    let usage = val.get("usage");
    let field = |key: &str| usage.and_then(|u| u.get(key)).and_then(Value::as_u64);
    TaskUsage {
        total_tokens: field("total_tokens"),
        tool_uses: field("tool_uses").and_then(|n| u32::try_from(n).ok()),
        // Background shells report `duration_ms` at the top level instead of under `usage`.
        duration_ms: field("duration_ms")
            .or_else(|| val.get("duration_ms").and_then(Value::as_u64)),
    }
}

fn parse_task_started(val: &Value) -> Option<EventPayload> {
    Some(EventPayload::TaskStarted {
        task_id: task_id(val)?,
        tool_use_id: task_tool_use_id(val),
        task_type: first_str(val, &["task_type", "taskType"])
            .unwrap_or_else(|| "unknown".to_owned()),
        description: task_description(val),
        subagent_type: first_str(val, &["subagent_type", "subagentType"]),
        is_backgrounded: val
            .get("is_backgrounded")
            .or_else(|| val.get("isBackgrounded"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn parse_task_progress(val: &Value) -> Option<EventPayload> {
    Some(EventPayload::TaskProgress {
        task_id: task_id(val)?,
        tool_use_id: task_tool_use_id(val),
        description: task_description(val),
        last_tool_name: first_str(val, &["last_tool_name", "lastToolName"]),
        usage: parse_task_usage(val),
    })
}

fn parse_task_notification(val: &Value) -> Option<EventPayload> {
    Some(EventPayload::TaskFinished {
        task_id: task_id(val)?,
        tool_use_id: task_tool_use_id(val),
        status: first_str(val, &["status"]).unwrap_or_else(|| "unknown".to_owned()),
        summary: first_str(val, &["summary"]).unwrap_or_default(),
        output_file: first_str(val, &["output_file", "outputFile"]),
        usage: parse_task_usage(val),
    })
}

fn parse_background_task(item: &Value) -> Option<BackgroundTaskInfo> {
    Some(BackgroundTaskInfo {
        task_id: first_str(item, &["task_id", "taskId", "id"])?,
        task_type: first_str(item, &["task_type", "taskType"])
            .unwrap_or_else(|| "unknown".to_owned()),
        description: task_description(item),
        subagent_type: first_str(item, &["subagent_type", "subagentType"]),
        start_time_ms: item
            .get("start_time")
            .or_else(|| item.get("startTime"))
            .and_then(Value::as_u64),
    })
}

fn parse_stream_event(val: &Value) -> Vec<EventPayload> {
    let Some(ev) = val.get("event") else {
        return Vec::new();
    };
    if ev.get("type").and_then(Value::as_str) != Some("content_block_delta") {
        return Vec::new();
    }
    let Some(delta) = ev.get("delta") else {
        return Vec::new();
    };
    match delta.get("type").and_then(Value::as_str) {
        Some("text_delta") => delta
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| EventPayload::TextDelta { text: s.to_owned() })
            .into_iter()
            .collect(),
        Some("thinking_delta") => delta
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| EventPayload::ThinkingDelta { text: s.to_owned() })
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_assistant(val: &Value) -> Vec<EventPayload> {
    let thinking_duration_ms = val.get("thinking_duration_ms").and_then(Value::as_u64);
    let Some(blocks) = val
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("thinking") => {
                let text = block
                    .get("thinking")
                    .or_else(|| block.get("text"))
                    .and_then(Value::as_str);
                if let Some(text) = text
                    && !text.is_empty()
                {
                    let duration_ms = block
                        .get("duration_ms")
                        .and_then(Value::as_u64)
                        .or(thinking_duration_ms);
                    out.push(EventPayload::AssistantThinking {
                        text: text.to_owned(),
                        duration_ms,
                    });
                }
            }
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    out.push(EventPayload::AssistantText {
                        text: text.to_owned(),
                        thinking_duration_ms,
                    });
                }
            }
            Some("tool_use") => {
                let tool_use_id = str_field(block, "id").unwrap_or_default();
                let tool_name = str_field(block, "name").unwrap_or_else(|| "unknown".to_owned());
                let input = block.get("input").cloned().unwrap_or(Value::Null);
                out.push(EventPayload::ToolCall {
                    tool_use_id,
                    tool_name,
                    input,
                });
            }
            _ => {}
        }
    }
    out
}

fn parse_user(val: &Value) -> Vec<EventPayload> {
    // Replayed user messages are acknowledgments of our own stdin frames; ignore them here.
    if val
        .get("isReplay")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Vec::new();
    }

    let Some(blocks) = val
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) == Some("tool_result") {
            let tool_use_id = str_field(block, "tool_use_id").unwrap_or_default();
            let is_error = block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let content = extract_tool_result_content(block.get("content"));
            let images = extract_tool_result_images(&tool_use_id, block.get("content"));
            out.push(EventPayload::ToolResult {
                tool_use_id,
                content,
                is_error,
            });
            out.extend(images);
        }
    }
    out
}

/// Image blocks inside a tool result (`{"type":"image","source":{"type":"base64",…}}`),
/// e.g. a `Read` of a PNG or an MCP screenshot. The daemon stores the bytes.
fn extract_tool_result_images(tool_use_id: &str, content: Option<&Value>) -> Vec<EventPayload> {
    let Some(items) = content.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("image"))
        .filter_map(|item| {
            let source = item.get("source")?;
            if source.get("type").and_then(Value::as_str) != Some("base64") {
                return None;
            }
            let data = str_field(source, "data").filter(|d| !d.is_empty())?;
            let media_type = str_field(source, "media_type")
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            Some(EventPayload::ToolImage {
                tool_use_id: tool_use_id.to_owned(),
                media_type,
                width: None,
                height: None,
                size_bytes: 0,
                file: None,
                data_base64: Some(data),
            })
        })
        .collect()
}

fn parse_control_request(val: &Value) -> Vec<EventPayload> {
    let Some(request_id) = str_field(val, "request_id") else {
        return Vec::new();
    };
    let Some(req) = val.get("request") else {
        return Vec::new();
    };
    if req.get("subtype").and_then(Value::as_str) != Some("can_use_tool") {
        return Vec::new();
    }
    let tool_name = str_field(req, "tool_name").unwrap_or_else(|| "unknown".to_owned());
    let tool_use_id = str_field(req, "tool_use_id");
    let description = str_field(req, "description");
    let input = req.get("input").cloned().unwrap_or(Value::Null);
    let suggestions = req
        .get("permission_suggestions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    vec![EventPayload::PermissionRequest {
        request_id,
        tool_use_id,
        tool_name,
        description,
        input,
        suggestions,
    }]
}

/// `control_cancel_request`: Claude Code withdrew a pending `can_use_tool` request (for
/// example after an interrupt); its answer is no longer read.
fn parse_control_cancel_request(val: &Value) -> Vec<EventPayload> {
    let Some(request_id) = str_field(val, "request_id") else {
        return Vec::new();
    };
    vec![EventPayload::PermissionCancelled {
        request_id,
        reason: "Withdrawn by the engine".to_owned(),
    }]
}

fn parse_rate_limit(val: &Value) -> Vec<EventPayload> {
    let Some(info) = val.get("rate_limit_info") else {
        return Vec::new();
    };
    let status = str_field(info, "status").unwrap_or_else(|| "unknown".to_owned());
    let rate_limit_type = str_field(info, "rateLimitType");
    let resets_at = info.get("resetsAt").and_then(Value::as_i64);

    // Claude Code 2.1.336 reports per-window utilization under `unifiedWindows`.
    let utilization = info
        .get("unifiedWindows")
        .and_then(Value::as_object)
        .and_then(|windows| {
            rate_limit_type
                .as_deref()
                .and_then(|k| windows.get(k))
                .or_else(|| windows.values().next())
        })
        .and_then(|w| w.get("utilization"))
        .and_then(Value::as_f64)
        .or_else(|| info.get("utilization").and_then(Value::as_f64));

    vec![EventPayload::RateLimit {
        info: RateLimitStatus {
            status,
            rate_limit_type,
            utilization,
            resets_at,
            windows: crate::quota::claude_windows(info),
            plan: None,
        },
    }]
}

fn parse_result(val: &Value) -> Vec<EventPayload> {
    let subtype = val.get("subtype").and_then(Value::as_str);
    let subtype_is_error = subtype.is_some_and(|s| s == "error" || s.starts_with("error_"));
    let is_error = val
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || subtype_is_error;

    let raw_result = str_field(val, "result");
    let result_text = if is_error {
        raw_result
            .filter(|s| !s.trim().is_empty())
            .or_else(|| extract_result_errors(val))
            .or_else(|| str_field(val, "message").filter(|s| !s.trim().is_empty()))
            .or_else(|| subtype.map(str::to_owned))
    } else {
        raw_result
    };

    let duration_ms = val.get("duration_ms").and_then(Value::as_u64).unwrap_or(0);
    let cost_usd = val
        .get("total_cost_usd")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    let usage_obj = val.get("usage");
    let input_tokens = usage_obj
        .and_then(|u| u.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = usage_obj
        .and_then(|u| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = usage_obj
        .and_then(|u| u.get("cache_read_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_creation_tokens = usage_obj
        .and_then(|u| u.get("cache_creation_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thinking_tokens = usage_obj
        .and_then(|u| u.get("output_tokens_details"))
        .and_then(|d| d.get("thinking_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    vec![EventPayload::TurnComplete {
        usage: TurnUsage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_creation_tokens,
            thinking_tokens,
            cost_usd,
            duration_ms,
            context: parse_result_context(val),
        },
        is_error,
        result_text,
    }]
}

/// Context-window fill after a turn: the last API call's prompt (`input` + cache read +
/// cache creation) plus its output, over the model's `contextWindow` from `modelUsage`.
///
/// `usage` itself sums every API call of the turn and would overstate the fill. When
/// several models ran (e.g. a subagent on another model), the entry that processed the
/// most prompt tokens is taken as the main model. Turns without an API call (`/compact`,
/// `/context`) report no context.
fn parse_result_context(val: &Value) -> Option<ContextUsage> {
    let last_call = val
        .get("usage")
        .and_then(|u| u.get("iterations"))
        .and_then(Value::as_array)
        .and_then(|calls| calls.last())?;
    let tokens = |key: &str| last_call.get(key).and_then(Value::as_u64).unwrap_or(0);
    let used_tokens = tokens("input_tokens")
        + tokens("cache_read_input_tokens")
        + tokens("cache_creation_input_tokens")
        + tokens("output_tokens");
    if used_tokens == 0 {
        return None;
    }
    let window_tokens = val
        .get("modelUsage")
        .and_then(Value::as_object)
        .and_then(|models| {
            models
                .values()
                .filter_map(|m| {
                    let window = m.get("contextWindow").and_then(Value::as_u64)?;
                    let prompt = [
                        "inputTokens",
                        "cacheReadInputTokens",
                        "cacheCreationInputTokens",
                    ]
                    .iter()
                    .filter_map(|k| m.get(*k).and_then(Value::as_u64))
                    .sum::<u64>();
                    Some((prompt, window))
                })
                .max_by_key(|(prompt, _)| *prompt)
                .map(|(_, window)| window)
        })
        .unwrap_or(0);
    Some(ContextUsage {
        used_tokens,
        window_tokens,
    })
}

/// Parses the response body of a Claude Code `get_context_usage` control request
/// (`totalTokens` over the effective `maxTokens`, which already reflects any
/// auto-compact window the CLI applies).
pub fn parse_context_usage_response(response: &Value) -> Option<ContextUsage> {
    let used_tokens = response.get("totalTokens").and_then(Value::as_u64)?;
    let window_tokens = response
        .get("maxTokens")
        .or_else(|| response.get("rawMaxTokens"))
        .and_then(Value::as_u64)?;
    Some(ContextUsage {
        used_tokens,
        window_tokens,
    })
}

fn extract_result_errors(val: &Value) -> Option<String> {
    if let Some(errors) = val.get("errors").and_then(Value::as_array) {
        let joined = errors
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .or_else(|| str_field(item, "message"))
            })
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    if let Some(err) = val.get("error") {
        if let Some(s) = err.as_str()
            && !s.trim().is_empty()
        {
            return Some(s.to_owned());
        }
        if let Some(msg) = str_field(err, "message")
            && !msg.trim().is_empty()
        {
            return Some(msg);
        }
    }
    None
}

fn extract_tool_result_content(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .or_else(|| str_field(item, "text"))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded from Claude Code 2.1.340 (`--model haiku`): a PreToolUse hook deny in
    /// bypass mode, `set_permission_mode` / `set_model` control responses, a plain turn,
    /// a manual `/compact` and a `/context` passthrough.
    #[test]
    fn parses_real_2_1_340_control_and_compaction_fixture() {
        let fixture = include_str!("../../tests/fixtures/claude_2_1_340_control_compact.jsonl");
        let mut events = Vec::new();
        for line in fixture.lines() {
            events.extend(parse_stream_line(line).unwrap());
        }

        // Control requests/responses (hook_callback, mode/model acks) yield no events.
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, EventPayload::PermissionRequest { .. }))
        );
        // The hook deny surfaces as an errored tool result.
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::ToolResult { content, is_error: true, .. }
                if content.contains("PreToolUse:Bash hook error: blocked by probe")
        )));

        let compactions: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::ContextCompacted {
                    trigger,
                    pre_tokens,
                    post_tokens,
                } => Some((trigger.clone(), *pre_tokens, *post_tokens)),
                _ => None,
            })
            .collect();
        assert_eq!(
            compactions,
            vec![("manual".to_owned(), Some(24_746), Some(4_608))]
        );

        let contexts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::TurnComplete { usage, .. } => Some(usage.context),
                _ => None,
            })
            .collect();
        // Two real turns carry the last API call's fill over the model's raw window;
        // `/compact` and `/context` make no API call and report no context.
        assert_eq!(
            contexts,
            vec![
                Some(ContextUsage {
                    used_tokens: 2 + 21_663 + 2_373 + 267,
                    window_tokens: 1_000_000
                }),
                Some(ContextUsage {
                    used_tokens: 2 + 24_036 + 633 + 74,
                    window_tokens: 1_000_000
                }),
                None,
                None,
            ]
        );
        // `/context` output arrives as regular assistant text.
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::AssistantText { text, .. } if text.starts_with("## Context Usage")
        )));
    }

    #[test]
    fn result_context_prefers_main_model_and_get_context_usage_parses() {
        let result = serde_json::json!({
            "type": "result", "subtype": "success", "is_error": false,
            "usage": { "iterations": [
                { "input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 0 },
                { "input_tokens": 1, "output_tokens": 9, "cache_read_input_tokens": 150_000, "cache_creation_input_tokens": 40 }
            ]},
            "modelUsage": {
                "claude-haiku-5-5": { "inputTokens": 50, "cacheReadInputTokens": 900, "contextWindow": 200_000 },
                "claude-opus-5-5": { "inputTokens": 20, "cacheReadInputTokens": 300_000, "contextWindow": 1_000_000 }
            }
        });
        assert_eq!(
            parse_result_context(&result),
            Some(ContextUsage {
                used_tokens: 150_050,
                window_tokens: 1_000_000
            })
        );
        // Missing modelUsage keeps the fill with an unknown window.
        let bare = serde_json::json!({ "usage": { "iterations": [{ "input_tokens": 7 }] } });
        assert_eq!(
            parse_result_context(&bare),
            Some(ContextUsage {
                used_tokens: 7,
                window_tokens: 0
            })
        );

        let response = serde_json::json!({
            "totalTokens": 24_702, "maxTokens": 400_000, "rawMaxTokens": 400_000,
            "autocompactSource": "experiment", "percentage": 6
        });
        assert_eq!(
            parse_context_usage_response(&response),
            Some(ContextUsage {
                used_tokens: 24_702,
                window_tokens: 400_000
            })
        );
        assert_eq!(parse_context_usage_response(&serde_json::json!({})), None);
    }

    #[test]
    fn parses_real_2_1_336_fixture_transcript() {
        let fixture = include_str!("../../tests/fixtures/claude_2_1_336_turn.jsonl");
        let mut events = Vec::new();
        for line in fixture.lines() {
            let parsed = parse_stream_line(line).unwrap();
            events.extend(parsed);
        }

        assert!(events
            .iter()
            .any(|e| matches!(e, EventPayload::SessionInit { model, tools, .. } if model == "claude-opus-5-5" && tools.contains(&"Bash".to_owned()))));
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::AssistantThinking { text, duration_ms }
                if text.contains("echo ok") && *duration_ms == Some(180)
        )));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, EventPayload::TextDelta { text } if text == "Done: "))
        );
        assert!(
            events.iter().any(
                |e| matches!(e, EventPayload::ToolCall { tool_name, .. } if tool_name == "Bash")
            )
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, EventPayload::ToolResult { content, is_error, .. } if content == "ok" && !is_error)));
        assert!(events
            .iter()
            .any(|e| matches!(e, EventPayload::PermissionRequest { tool_name, .. } if tool_name == "Write")));
        assert!(events.iter().any(
            |e| matches!(e, EventPayload::RateLimit { info } if info.utilization == Some(0.01))
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::TurnComplete {
                is_error: false,
                ..
            }
        )));
    }

    #[test]
    fn parse_initialize_commands_extracts_descriptions_hints_and_compacts_long_text() {
        let long_desc = "This is a very long slash command description that definitely exceeds sixty characters in length\nSecond line ignored";
        let line = serde_json::json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": "hespa_init_1",
                "response": {
                    "commands": [
                        {
                            "name": "/compact",
                            "menuDescription": "Compact conversation history",
                            "description": "Longer fallback description",
                            "argumentHint": "[instructions]"
                        },
                        {
                            "name": "review",
                            "description": long_desc,
                            "argumentHint": "  [pr-number]  "
                        },
                        {
                            "name": "   ",
                            "description": "ignored blank name"
                        }
                    ]
                }
            }
        })
        .to_string();

        let cmds = parse_initialize_commands(&line);
        assert_eq!(cmds.len(), 2);

        assert_eq!(cmds[0].name, "compact");
        assert_eq!(cmds[0].description, "Compact conversation history");
        assert_eq!(cmds[0].argument_hint, "[instructions]");

        assert_eq!(cmds[1].name, "review");
        assert!(cmds[1].description.ends_with('…'));
        assert_eq!(cmds[1].description.chars().count(), 61);
        assert!(!cmds[1].description.contains("Second line"));
        assert_eq!(cmds[1].argument_hint, "[pr-number]");

        // Non-initialize or malformed lines return empty.
        assert!(parse_initialize_commands("not json").is_empty());
        assert!(parse_initialize_commands(r#"{"type":"system","subtype":"init"}"#).is_empty());
        assert!(
            parse_initialize_commands(r#"{"type":"control_response","response":{}}"#).is_empty()
        );
    }

    #[test]
    fn system_init_slash_commands_and_merge_preserve_rich_metadata() {
        let init_line = r#"{"type":"control_response","response":{"subtype":"success","response":{"commands":[{"name":"compact","menuDescription":"Compact context","argumentHint":"[focus]"},{"name":"cost","description":"Show token cost"}]}}}"#;
        let sys_line = r#"{"type":"system","subtype":"init","model":"claude-opus-5-5","claude_code_version":"2.1.336","permissionMode":"manual","apiKeySource":"none","tools":["Bash"],"mcp_servers":[],"slash_commands":["/compact","clear","COST","  ",{"name":"doctor","description":"Check health"}]}"#;

        let init_cmds = parse_initialize_commands(init_line);
        let events = parse_stream_line(sys_line).unwrap();
        let EventPayload::SessionInit { slash_commands, .. } = &events[0] else {
            panic!("expected SessionInit");
        };

        assert_eq!(slash_commands.len(), 4);
        assert_eq!(slash_commands[0].name, "compact");
        assert_eq!(slash_commands[1].name, "clear");
        assert_eq!(slash_commands[3].name, "doctor");
        assert_eq!(slash_commands[3].description, "Check health");

        let merged = merge_slash_commands(&init_cmds, slash_commands);
        assert_eq!(merged.len(), 4);
        assert_eq!(merged[0].name, "compact");
        assert_eq!(merged[0].description, "Compact context");
        assert_eq!(merged[0].argument_hint, "[focus]");
        assert_eq!(merged[1].name, "cost");
        assert_eq!(merged[1].description, "Show token cost");
        assert_eq!(merged[2].name, "clear");
        assert_eq!(merged[2].description, "");
        assert_eq!(merged[3].name, "doctor");
        assert_eq!(merged[3].description, "Check health");
    }

    #[test]
    fn system_init_emits_warning_when_hespa_mcp_server_not_connected() {
        // Connected hespa MCP server -> only SessionInit, no warning notice.
        let ok_line = r#"{"type":"system","subtype":"init","model":"claude-opus-5-5","claude_code_version":"2.1.336","permissionMode":"manual","apiKeySource":"none","tools":["Bash"],"mcp_servers":[{"name":"hespa","status":"connected"}],"slash_commands":[]}"#;
        let ok_events = parse_stream_line(ok_line).unwrap();
        assert_eq!(ok_events.len(), 1);
        assert!(matches!(
            &ok_events[0],
            EventPayload::SessionInit { mcp_servers, .. } if mcp_servers == &vec!["hespa".to_owned()]
        ));

        // Failed / error / disconnected statuses -> explicit SystemNotice warning.
        for (status, extra, expected_fragment) in [
            ("failed", "", "failed"),
            ("disconnected", "", "disconnected"),
            (
                "error",
                r#","error":"connection refused""#,
                "connection refused",
            ),
        ] {
            let line = format!(
                r#"{{"type":"system","subtype":"init","model":"claude-opus-5-5","claude_code_version":"2.1.336","permissionMode":"manual","apiKeySource":"none","tools":[],"mcp_servers":[{{"name":"hespa","status":"{status}"{extra}}},{{"name":"github","status":"failed"}}],"slash_commands":[]}}"#
            );
            let events = parse_stream_line(&line).unwrap();
            assert_eq!(
                events.len(),
                2,
                "expected SessionInit + SystemNotice for status `{status}`, got {events:?}"
            );
            assert!(matches!(&events[0], EventPayload::SessionInit { .. }));
            assert!(matches!(
                &events[1],
                EventPayload::SystemNotice { message }
                    if message.contains("Hespa MCP server") && message.contains(expected_fragment)
            ));
        }
    }
}
