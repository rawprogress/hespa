//! Scripted, engine-agnostic replay engine for demos, end-to-end tests and screenshots.
//!
//! A *scenario* is a JSON document with turns made of steps (text, thinking, tool calls,
//! permission prompts, plan reviews, questions, subagents, task lists, file writes). The
//! daemon runs real sessions against it — persistence, broadcasts, Needs-You, Kanban and
//! every client behave exactly as with a real engine CLI, with zero API calls.
//!
//! ```json
//! {
//!   "name": "demo",
//!   "model": "replay-sonnet",
//!   "turns": [
//!     { "match": ["refactor"], "steps": [
//!         { "type": "text", "text": "Looking at {{prompt}}…" },
//!         { "type": "permission", "tool": "Edit",
//!           "input": { "file_path": "src/lib.rs", "old_string": "a", "new_string": "b" },
//!           "allow": [ { "type": "tool", "name": "Edit", "input": { … }, "result": "ok" } ],
//!           "deny": [ { "type": "text", "text": "Skipped." } ] }
//!     ] },
//!     { "steps": [ { "type": "text", "text": "Echo: {{prompt}}" } ] }
//!   ]
//! }
//! ```
//!
//! The first turn whose `match` substrings (case-insensitive) occur in the user message and
//! whose optional `engines` filter contains the session's engine runs; otherwise the first
//! turn without `match` (the default). Strings support `{{prompt}}`, `{{engine}}`, after a
//! question was answered `{{answer}}`, and inside a `repeat` step `{{i}}` (1-based).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use hespa_proto::{
    EngineAvailability, EngineKind, EngineModelInfo, EventPayload, PermissionBehavior,
    TaskListItem, TaskUsage, TurnUsage,
};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{Mutex, mpsc, oneshot};
use uuid::Uuid;

use crate::{
    EngineCapabilities, EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig,
};

/// Built-in scenarios, addressable as `builtin:<name>`.
pub const BUILTIN_SCENARIOS: &[(&str, &str)] = &[
    ("demo", include_str!("../fixtures/replay/demo.json")),
    ("e2e", include_str!("../fixtures/replay/e2e.json")),
];

/// Every engine kind a replay daemon serves.
pub const REPLAY_ENGINES: &[EngineKind] = &[
    EngineKind::ClaudeCode,
    EngineKind::Codex,
    EngineKind::Gemini,
    EngineKind::Antigravity,
    EngineKind::Acp,
];

/// Upper bound for a single `delay` step (keeps a bad fixture from hanging a session).
const MAX_DELAY_MS: u64 = 10_000;

/// Upper bound for a `repeat` step's `count` (long transcripts for paging tests).
const MAX_REPEAT: u32 = 5_000;

/// A parsed scenario document.
#[derive(Debug, Clone, Deserialize)]
pub struct Scenario {
    #[serde(default)]
    pub name: String,
    /// Model reported in `SessionInit` when the bot has none configured.
    #[serde(default)]
    pub model: Option<String>,
    /// Pause between streamed text chunks (default 15 ms; 0 = no pacing).
    #[serde(default)]
    pub chunk_delay_ms: Option<u64>,
    #[serde(default)]
    pub turns: Vec<ScenarioTurn>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScenarioTurn {
    /// Substrings (case-insensitive); any hit selects the turn. Empty = default turn.
    #[serde(default)]
    pub r#match: Vec<String>,
    /// Engine wire names (`claude_code`, `codex`, …); empty = every engine.
    #[serde(default)]
    pub engines: Vec<String>,
    #[serde(default)]
    pub steps: Vec<Step>,
}

/// One scripted step.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Step {
    /// Streams `text` as deltas, then the final assistant text.
    Text { text: String },
    /// Thinking block.
    Thinking { text: String },
    /// A tool call and its result.
    Tool {
        name: String,
        #[serde(default)]
        input: Value,
        #[serde(default)]
        result: String,
        #[serde(default)]
        is_error: bool,
    },
    /// Permission prompt (also plan reviews via `ExitPlanMode` and questions via
    /// `AskUserQuestion`); waits for the decision, then runs `allow` or `deny`.
    Permission {
        tool: String,
        #[serde(default)]
        input: Value,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        suggestions: Vec<Value>,
        #[serde(default)]
        allow: Vec<Step>,
        #[serde(default)]
        deny: Vec<Step>,
    },
    /// A subagent (`Agent` tool) with nested activity.
    Subagent {
        description: String,
        #[serde(default)]
        subagent_type: Option<String>,
        #[serde(default)]
        steps: Vec<Step>,
        #[serde(default)]
        summary: String,
    },
    /// Replaces the engine's task checklist.
    Todo { items: Vec<TaskListItem> },
    /// Writes a file relative to the session workspace (never outside it).
    WriteFile { path: String, content: String },
    /// Pauses the turn.
    Delay { ms: u64 },
    /// Emits a raw Hespa event.
    Emit { event: Value },
    /// Ends the turn as failed with `message`.
    Fail { message: String },
    /// Runs `steps` `count` times (at most 5000); `{{i}}` is the 1-based iteration.
    Repeat { count: u32, steps: Vec<Step> },
}

impl Scenario {
    /// Parses a scenario JSON document.
    pub fn parse(json: &str) -> Result<Self, EngineError> {
        let scenario: Self = serde_json::from_str(json)?;
        Ok(scenario)
    }

    /// Loads `builtin:<name>` or a JSON file path.
    pub fn load(spec: &str) -> Result<Self, EngineError> {
        if let Some(name) = spec.strip_prefix("builtin:") {
            let Some((_, json)) = BUILTIN_SCENARIOS.iter().find(|(n, _)| *n == name) else {
                let known: Vec<&str> = BUILTIN_SCENARIOS.iter().map(|(n, _)| *n).collect();
                return Err(EngineError::HealthCheck(format!(
                    "unknown built-in replay scenario `{name}` (known: {})",
                    known.join(", ")
                )));
            };
            return Self::parse(json);
        }
        let json = std::fs::read_to_string(spec).map_err(|source| EngineError::Spawn {
            binary: spec.to_owned(),
            source,
        })?;
        Self::parse(&json)
    }

    /// Picks the turn for `prompt` on `engine`.
    fn select(&self, prompt: &str, engine: EngineKind) -> Option<&ScenarioTurn> {
        let lower = prompt.to_lowercase();
        let engine_ok = |t: &ScenarioTurn| {
            t.engines.is_empty() || t.engines.iter().any(|e| e == engine.as_str())
        };
        self.turns
            .iter()
            .filter(|t| engine_ok(t) && !t.r#match.is_empty())
            .find(|t| t.r#match.iter().any(|m| lower.contains(&m.to_lowercase())))
            .or_else(|| {
                self.turns
                    .iter()
                    .find(|t| engine_ok(t) && t.r#match.is_empty())
            })
    }
}

/// Engine factory that serves every engine kind from one [`Scenario`].
#[derive(Debug, Clone)]
pub struct ScenarioEngineFactory {
    scenario: Arc<Scenario>,
}

impl ScenarioEngineFactory {
    pub fn new(scenario: Scenario) -> Self {
        Self {
            scenario: Arc::new(scenario),
        }
    }

    /// `builtin:<name>` or a path to a scenario JSON file.
    pub fn load(spec: &str) -> Result<Self, EngineError> {
        Scenario::load(spec).map(Self::new)
    }

    /// Every engine kind reported as installed and logged in (replay).
    pub fn availability(&self) -> Vec<EngineAvailability> {
        let model = self
            .scenario
            .model
            .clone()
            .unwrap_or_else(|| "replay".to_owned());
        REPLAY_ENGINES
            .iter()
            .map(|&engine| EngineAvailability {
                engine,
                available: true,
                version: Some(format!("replay ({})", self.scenario.name)),
                logged_in: true,
                models: vec![EngineModelInfo {
                    id: model.clone(),
                    display_name: format!("{model} (replay)"),
                }],
                acp_presets: Vec::new(),
            })
            .collect()
    }
}

#[async_trait]
impl EngineFactory for ScenarioEngineFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        let (tx, rx) = mpsc::channel(256);
        let handle = ScenarioHandle {
            scenario: Arc::clone(&self.scenario),
            engine: config.engine,
            model: config
                .model
                .clone()
                .or_else(|| self.scenario.model.clone())
                .unwrap_or_else(|| "replay".to_owned()),
            permission_mode: format!("{:?}", config.permissions),
            workspace: config.workspace_path.clone(),
            tx: Mutex::new(Some(tx)),
            initialized: AtomicBool::new(config.resume),
            interrupted: Arc::new(AtomicBool::new(false)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            counter: Arc::new(AtomicU64::new(0)),
        };
        Ok((Box::new(handle), rx))
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        Ok(EngineHealth {
            binary_path: "replay".to_owned(),
            version: format!("replay ({})", self.scenario.name),
            logged_in: true,
            auth_method: Some("replay".to_owned()),
            subscription_type: Some("scenario".to_owned()),
        })
    }

    async fn list_models(&self) -> Vec<EngineModelInfo> {
        self.availability()
            .into_iter()
            .next()
            .map(|a| a.models)
            .unwrap_or_default()
    }
}

type Decision = (PermissionBehavior, Value);

struct ScenarioHandle {
    scenario: Arc<Scenario>,
    engine: EngineKind,
    model: String,
    permission_mode: String,
    workspace: PathBuf,
    tx: Mutex<Option<mpsc::Sender<EventPayload>>>,
    initialized: AtomicBool,
    interrupted: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Decision>>>>,
    counter: Arc<AtomicU64>,
}

impl std::fmt::Debug for ScenarioHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScenarioHandle")
            .field("scenario", &self.scenario.name)
            .field("engine", &self.engine)
            .finish_non_exhaustive()
    }
}

/// State of one running scripted turn.
struct TurnRun {
    tx: mpsc::Sender<EventPayload>,
    engine: EngineKind,
    prompt: String,
    answer: String,
    workspace: PathBuf,
    chunk_delay: Duration,
    interrupted: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Decision>>>>,
    counter: Arc<AtomicU64>,
    final_text: String,
    /// Current iteration of the innermost `repeat` step (`{{i}}`).
    iteration: u32,
}

enum Flow {
    Continue,
    Stop,
    Failed(String),
}

impl TurnRun {
    fn fill(&self, s: &str) -> String {
        s.replace("{{prompt}}", &self.prompt)
            .replace("{{engine}}", self.engine.as_str())
            .replace("{{answer}}", &self.answer)
            .replace("{{i}}", &self.iteration.to_string())
    }

    fn fill_value(&self, v: &Value) -> Value {
        match v {
            Value::String(s) => Value::String(self.fill(s)),
            Value::Array(items) => Value::Array(items.iter().map(|i| self.fill_value(i)).collect()),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), self.fill_value(v)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn next_id(&self, prefix: &str) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        format!("replay-{prefix}-{n}")
    }

    async fn send(&self, ev: EventPayload) -> bool {
        !self.interrupted.load(Ordering::Relaxed) && self.tx.send(ev).await.is_ok()
    }

    /// Runs `steps`; `parent` wraps events as subagent activity.
    async fn run_steps(&mut self, steps: &[Step], parent: Option<&str>) -> Flow {
        for step in steps {
            match Box::pin(self.run_step(step, parent)).await {
                Flow::Continue => {}
                other => return other,
            }
        }
        Flow::Continue
    }

    async fn emit(&self, ev: EventPayload, parent: Option<&str>) -> bool {
        match parent {
            Some(p) => {
                self.send(EventPayload::SubagentActivity {
                    parent_tool_use_id: p.to_owned(),
                    event: Box::new(ev),
                })
                .await
            }
            None => self.send(ev).await,
        }
    }

    async fn run_step(&mut self, step: &Step, parent: Option<&str>) -> Flow {
        let ok = match step {
            Step::Text { text } => {
                let text = self.fill(text);
                if parent.is_none() {
                    for chunk in chunks(&text, 24) {
                        if !self.send(EventPayload::TextDelta { text: chunk }).await {
                            return Flow::Stop;
                        }
                        if !self.chunk_delay.is_zero() {
                            tokio::time::sleep(self.chunk_delay).await;
                        }
                    }
                    if !self.final_text.is_empty() {
                        self.final_text.push_str("\n\n");
                    }
                    self.final_text.push_str(&text);
                }
                self.emit(
                    EventPayload::AssistantText {
                        text,
                        thinking_duration_ms: None,
                    },
                    parent,
                )
                .await
            }
            Step::Thinking { text } => {
                self.emit(
                    EventPayload::AssistantThinking {
                        text: self.fill(text),
                        duration_ms: Some(1200),
                    },
                    parent,
                )
                .await
            }
            Step::Tool {
                name,
                input,
                result,
                is_error,
            } => {
                let id = self.next_id("tool");
                self.emit(
                    EventPayload::ToolCall {
                        tool_use_id: id.clone(),
                        tool_name: name.clone(),
                        input: self.fill_value(input),
                    },
                    parent,
                )
                .await
                    && self
                        .emit(
                            EventPayload::ToolResult {
                                tool_use_id: id,
                                content: self.fill(result),
                                is_error: *is_error,
                            },
                            parent,
                        )
                        .await
            }
            Step::Permission {
                tool,
                input,
                description,
                suggestions,
                allow,
                deny,
            } => {
                let request_id = self.next_id("perm");
                let tool_use_id = self.next_id("tool");
                let input = self.fill_value(input);
                let (dtx, drx) = oneshot::channel();
                self.pending.lock().await.insert(request_id.clone(), dtx);
                if !self
                    .send(EventPayload::PermissionRequest {
                        request_id: request_id.clone(),
                        tool_use_id: Some(tool_use_id.clone()),
                        tool_name: tool.clone(),
                        description: description.as_deref().map(|d| self.fill(d)),
                        input: input.clone(),
                        suggestions: suggestions.clone(),
                    })
                    .await
                {
                    return Flow::Stop;
                }
                let Ok((behavior, updated)) = drx.await else {
                    return Flow::Stop;
                };
                if self.interrupted.load(Ordering::Relaxed) {
                    return Flow::Stop;
                }
                if matches!(behavior, PermissionBehavior::Reject { .. }) {
                    return Box::pin(self.run_steps(deny, parent)).await;
                }
                self.answer = first_answer(&updated);
                return Box::pin(self.run_steps(allow, parent)).await;
            }
            Step::Subagent {
                description,
                subagent_type,
                steps,
                summary,
            } => {
                let tool_use_id = self.next_id("agent");
                let task_id = self.next_id("task");
                let description = self.fill(description);
                if !(self
                    .send(EventPayload::ToolCall {
                        tool_use_id: tool_use_id.clone(),
                        tool_name: "Agent".to_owned(),
                        input: serde_json::json!({
                            "description": description,
                            "subagent_type": subagent_type.clone().unwrap_or_else(|| "general-purpose".to_owned()),
                            "prompt": description,
                        }),
                    })
                    .await
                    && self
                        .send(EventPayload::TaskStarted {
                            task_id: task_id.clone(),
                            tool_use_id: Some(tool_use_id.clone()),
                            task_type: "local_agent".to_owned(),
                            description: description.clone(),
                            subagent_type: subagent_type.clone(),
                            is_backgrounded: false,
                        })
                        .await)
                {
                    return Flow::Stop;
                }
                match Box::pin(self.run_steps(steps, Some(&tool_use_id))).await {
                    Flow::Continue => {}
                    other => return other,
                }
                let summary = self.fill(summary);
                self.send(EventPayload::TaskFinished {
                    task_id,
                    tool_use_id: Some(tool_use_id.clone()),
                    status: "completed".to_owned(),
                    summary: summary.clone(),
                    output_file: None,
                    usage: TaskUsage::default(),
                })
                .await
                    && self
                        .send(EventPayload::ToolResult {
                            tool_use_id,
                            content: summary,
                            is_error: false,
                        })
                        .await
            }
            Step::Todo { items } => {
                self.send(EventPayload::TaskListUpdated {
                    items: items
                        .iter()
                        .map(|i| TaskListItem {
                            content: self.fill(&i.content),
                            ..i.clone()
                        })
                        .collect(),
                })
                .await
            }
            Step::WriteFile { path, content } => {
                if let Err(err) = write_workspace_file(&self.workspace, path, &self.fill(content)) {
                    return Flow::Failed(err);
                }
                true
            }
            Step::Delay { ms } => {
                tokio::time::sleep(Duration::from_millis((*ms).min(MAX_DELAY_MS))).await;
                true
            }
            Step::Emit { event } => {
                match serde_json::from_value::<EventPayload>(self.fill_value(event)) {
                    Ok(ev) => self.emit(ev, parent).await,
                    Err(err) => return Flow::Failed(format!("invalid `emit` event: {err}")),
                }
            }
            Step::Fail { message } => return Flow::Failed(self.fill(message)),
            Step::Repeat { count, steps } => {
                let outer = self.iteration;
                for i in 1..=(*count).min(MAX_REPEAT) {
                    self.iteration = i;
                    match Box::pin(self.run_steps(steps, parent)).await {
                        Flow::Continue => {}
                        other => {
                            self.iteration = outer;
                            return other;
                        }
                    }
                }
                self.iteration = outer;
                true
            }
        };
        if ok { Flow::Continue } else { Flow::Stop }
    }
}

/// First answer of an answered `AskUserQuestion` input (`answers: {question: answer}`).
fn first_answer(updated: &Value) -> String {
    updated
        .get("answers")
        .and_then(Value::as_object)
        .and_then(|m| m.values().next())
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Splits `text` into char-boundary-safe chunks of about `size` chars.
fn chunks(text: &str, size: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(size.max(1))
        .map(|c| c.iter().collect())
        .collect()
}

/// Writes `rel` inside `workspace`; absolute paths and `..` are refused.
fn write_workspace_file(workspace: &Path, rel: &str, content: &str) -> Result<(), String> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!(
            "replay `write_file` path `{rel}` must stay inside the workspace"
        ));
    }
    let target = workspace.join(rel_path);
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    }
    std::fs::write(&target, content).map_err(|e| format!("writing {}: {e}", target.display()))
}

#[async_trait]
impl EngineHandle for ScenarioHandle {
    async fn send_user_message(&self, _delivery_id: Uuid, text: &str) -> Result<(), EngineError> {
        let sender = self.tx.lock().await.clone();
        let Some(tx) = sender else {
            return Err(EngineError::StdinClosed);
        };
        self.interrupted.store(false, Ordering::Relaxed);
        let send_init = !self.initialized.swap(true, Ordering::Relaxed);
        let turn = self.scenario.select(text, self.engine).cloned();
        let mut run = TurnRun {
            tx,
            engine: self.engine,
            prompt: text.trim().to_owned(),
            answer: String::new(),
            workspace: self.workspace.clone(),
            chunk_delay: Duration::from_millis(self.scenario.chunk_delay_ms.unwrap_or(15)),
            interrupted: Arc::clone(&self.interrupted),
            pending: Arc::clone(&self.pending),
            counter: Arc::clone(&self.counter),
            final_text: String::new(),
            iteration: 0,
        };
        let init = EventPayload::SessionInit {
            model: self.model.clone(),
            claude_code_version: format!("replay ({})", self.scenario.name),
            permission_mode: self.permission_mode.clone(),
            api_key_source: "replay".to_owned(),
            tools: vec![
                "Read".to_owned(),
                "Edit".to_owned(),
                "Write".to_owned(),
                "Bash".to_owned(),
                "Agent".to_owned(),
            ],
            mcp_servers: Vec::new(),
            slash_commands: Vec::new(),
        };
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            if send_init && run.tx.send(init).await.is_err() {
                return;
            }
            let steps = match turn {
                Some(t) => t.steps,
                None => vec![Step::Text {
                    text: "Replay engine: no scripted turn matches \"{{prompt}}\".".to_owned(),
                }],
            };
            let flow = run.run_steps(&steps, None).await;
            let interrupted = run.interrupted.load(Ordering::Relaxed);
            let (is_error, result_text) = match flow {
                Flow::Failed(message) => {
                    let _ = run
                        .tx
                        .send(EventPayload::Error {
                            message: message.clone(),
                        })
                        .await;
                    (true, Some(message))
                }
                _ if interrupted => (true, Some("Interrupted".to_owned())),
                Flow::Stop if run.tx.is_closed() => return,
                _ => (false, Some(run.final_text.clone())),
            };
            let output_tokens = u64::try_from(run.final_text.len() / 4).unwrap_or(0);
            let _ = run
                .tx
                .send(EventPayload::TurnComplete {
                    usage: TurnUsage {
                        input_tokens: 1200,
                        output_tokens,
                        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                        ..TurnUsage::default()
                    },
                    is_error,
                    result_text,
                })
                .await;
        });
        Ok(())
    }

    async fn respond_permission(
        &self,
        request_id: &str,
        behavior: PermissionBehavior,
        original_input: Value,
    ) -> Result<(), EngineError> {
        if let Some(tx) = self.pending.lock().await.remove(request_id) {
            let _ = tx.send((behavior, original_input));
        }
        Ok(())
    }

    async fn interrupt(&self) -> Result<(), EngineError> {
        self.interrupted.store(true, Ordering::Relaxed);
        // Wake every waiting prompt so the turn can finish.
        for (_, tx) in self.pending.lock().await.drain() {
            let _ = tx.send((PermissionBehavior::Reject { reason: None }, Value::Null));
        }
        Ok(())
    }

    async fn set_permission_mode(
        &self,
        _mode: hespa_proto::PermissionMode,
    ) -> Result<(), EngineError> {
        Ok(())
    }

    async fn set_model(&self, _model: Option<&str>) -> Result<(), EngineError> {
        Ok(())
    }

    async fn stop(&self) -> Result<(), EngineError> {
        self.interrupt().await?;
        let _ = self.tx.lock().await.take();
        Ok(())
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            supports_streaming: true,
            supports_resume: true,
            supports_interrupt: true,
            supports_interactive_permissions: true,
        }
    }
}

#[cfg(test)]
#[path = "scenario_tests.rs"]
mod tests;
