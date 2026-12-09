//! Deterministic replay engine backed by recorded `claude` JSONL transcripts.
//!
//! Runs through the exact same `claude::stream::StreamParser` as
//! production so daemon, inbox, SQLite, and TUI tests exercise real wire shapes
//! with zero API calls.

use std::sync::Arc;

use async_trait::async_trait;
use hespa_proto::{EventPayload, PermissionBehavior};
use serde_json::Value;
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

use crate::claude::parser::{merge_slash_commands, parse_initialize_commands};
use crate::claude::stream::StreamParser;
use crate::{
    EngineCapabilities, EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig,
};

/// Replays a scripted JSONL transcript each time a user message is sent.
#[derive(Debug, Clone)]
pub struct ReplayEngineFactory {
    transcript_jsonl: Arc<String>,
}

impl ReplayEngineFactory {
    pub fn from_jsonl(jsonl: impl Into<String>) -> Self {
        Self {
            transcript_jsonl: Arc::new(jsonl.into()),
        }
    }

    /// Built-in golden fixture recorded from Claude Code 2.1.336.
    pub fn builtin_fixture() -> Self {
        Self::from_jsonl(include_str!("../tests/fixtures/claude_2_1_336_turn.jsonl"))
    }
}

#[async_trait]
impl EngineFactory for ReplayEngineFactory {
    async fn spawn(
        &self,
        _config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        let (tx, rx) = mpsc::channel(128);
        let handle = ReplayHandle {
            transcript_jsonl: Arc::clone(&self.transcript_jsonl),
            tx: Mutex::new(Some(tx)),
        };
        Ok((Box::new(handle), rx))
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        Ok(EngineHealth {
            binary_path: "replay-fake-claude".to_owned(),
            version: "2.1.336 (Replay Fixture)".to_owned(),
            logged_in: true,
            auth_method: Some("replay".to_owned()),
            subscription_type: Some("fixture".to_owned()),
        })
    }
}

#[derive(Debug)]
struct ReplayHandle {
    transcript_jsonl: Arc<String>,
    tx: Mutex<Option<mpsc::Sender<EventPayload>>>,
}

#[async_trait]
impl EngineHandle for ReplayHandle {
    async fn send_user_message(&self, _delivery_id: Uuid, _text: &str) -> Result<(), EngineError> {
        let sender = self.tx.lock().await.clone();
        let Some(tx) = sender else {
            return Err(EngineError::StdinClosed);
        };
        let transcript = Arc::clone(&self.transcript_jsonl);
        tokio::spawn(async move {
            let mut init_commands = Vec::new();
            let mut stream = StreamParser::new();
            for line in transcript.lines() {
                let cmds = parse_initialize_commands(line);
                if !cmds.is_empty() {
                    init_commands = cmds;
                }
                if let Ok(events) = stream.parse_line(line) {
                    for mut ev in events {
                        if let EventPayload::SessionInit {
                            ref mut slash_commands,
                            ..
                        } = ev
                            && !init_commands.is_empty()
                        {
                            *slash_commands = merge_slash_commands(&init_commands, slash_commands);
                        }
                        if tx.send(ev).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Ok(())
    }

    async fn respond_permission(
        &self,
        _request_id: &str,
        _behavior: PermissionBehavior,
        _original_input: Value,
    ) -> Result<(), EngineError> {
        Ok(())
    }

    async fn interrupt(&self) -> Result<(), EngineError> {
        Ok(())
    }

    async fn stop(&self) -> Result<(), EngineError> {
        let mut guard = self.tx.lock().await;
        let _ = guard.take();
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
