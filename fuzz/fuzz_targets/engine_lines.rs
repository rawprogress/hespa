//! Engine stdout: every line through every engine parser and mapper (Claude stream-json,
//! Codex app-server JSON-RPC and exec JSONL, Gemini headless JSONL, Antigravity
//! stream-json, ACP JSON-RPC and `session/update` mapping).
#![no_main]

use hespa_engine::acp::mapping::UpdateMapper;
use hespa_engine::acp::wire::{self, Incoming as AcpIncoming};
use hespa_engine::antigravity::AgyStreamParser;
use hespa_engine::claude::stream::StreamParser;
use hespa_engine::codex::app_server::{AppServerMapper, Incoming as CodexIncoming, parse_incoming};
use hespa_engine::codex::parse_codex_jsonl_line;
use hespa_engine::gemini::parse_gemini_jsonl_line;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let mut claude = StreamParser::new();
    let mut codex = AppServerMapper::new("fuzz");
    let mut agy = AgyStreamParser::new(false, "agy");
    let mut acp = UpdateMapper::default();
    for line in text.lines() {
        let _ = claude.parse_line(line);
        match parse_incoming(line) {
            Some(CodexIncoming::Notification { method, params }) => {
                let _ = codex.on_notification(&method, &params);
            }
            Some(CodexIncoming::Request { id, method, params }) => {
                let _ = codex.on_request(&id, &method, &params);
            }
            _ => {}
        }
        let _ = parse_codex_jsonl_line(line);
        let _ = parse_gemini_jsonl_line(line);
        let _ = agy.parse_line(line);
        if let Some(AcpIncoming::Notification { params, .. } | AcpIncoming::Request { params, .. }) =
            wire::parse_incoming(line)
        {
            let update = params.get("update").unwrap_or(&params);
            let _ = acp.on_update(update);
            let _ = acp.permission_view(params.get("toolCall").unwrap_or(&params));
        }
    }
    let _ = agy.finish();
    let _ = acp.finish_turn(Ok(&serde_json::Value::Null), 1, false);
});
