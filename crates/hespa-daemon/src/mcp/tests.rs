use super::*;
use axum::body::Body;
use axum::http::Request;
use hespa_engine::replay::ReplayEngineFactory;
use hespa_proto::PermissionMode;
use tower::ServiceExt;

use crate::db::Store;
use crate::server::build_router;

#[tokio::test]
async fn mcp_server_auth_tools_list_and_thread_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(store, engine, None, "test".to_owned());
    let ws = tmp.path().join("bot1");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "alpha".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Test".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));

    // 1. Unauthorized without Bearer token
    let unauth_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // 2. tools/list succeeds with session Bearer token
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(list_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let val: Value = serde_json::from_slice(&bytes).unwrap();
    let tools = val["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "thread_open"));
    assert!(tools.iter().any(|t| t["name"] == "history_search"));
    assert!(tools.iter().any(|t| t["name"] == "bot_message"));
    assert!(tools.iter().any(|t| t["name"] == "knowledge_search"));
    assert!(tools.iter().any(|t| t["name"] == "remote_bot_message"));

    // 3. Call bot_list tool
    let call_body = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "bot_list", "arguments": {} }
    });
    let call_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(call_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(call_resp.status(), StatusCode::OK);
    let call_bytes = axum::body::to_bytes(call_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let call_val: Value = serde_json::from_slice(&call_bytes).unwrap();
    let text = call_val["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("alpha"));
}

#[tokio::test]
async fn mcp_schedule_proposal_and_thread_done_postfach() {
    use crate::manager::DaemonBroadcast;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(store, engine, None, "test".to_owned());
    let ws = tmp.path().join("bot-mcp");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "planner".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Planner".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let thread = mgr.create_thread(bot.id, "Digest check").unwrap();
    let token = mgr.mcp_registry().issue_token(bot.id, thread.id).await;
    let app = build_router(Arc::clone(&mgr));

    let mut bcast = mgr.subscribe();

    // 1. schedule_create
    let create_req = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "schedule_create",
            "arguments": {
                "name": "hourly-audit",
                "kind": "every",
                "spec": "3600",
                "prompt": "Check build health",
                "target": "thread",
                "active_hours": "08:00-22:00",
                "idle_only": true
            }
        }
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(create_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let jobs = mgr.list_jobs(Some(bot.id)).unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].name, "hourly-audit");
    let job_id = jobs[0].id;

    // 2. schedule_list
    let list_req = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": { "name": "schedule_list", "arguments": {} }
    });
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(list_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let list_bytes = axum::body::to_bytes(list_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let list_val: Value = serde_json::from_slice(&list_bytes).unwrap();
    assert!(
        list_val["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("hourly-audit")
    );

    // 3. schedule_delete
    let del_req = json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "tools/call",
        "params": {
            "name": "schedule_delete",
            "arguments": { "job_id": job_id.to_string() }
        }
    });
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(del_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    assert!(mgr.list_jobs(Some(bot.id)).unwrap().is_empty());

    // 4. user_core_propose
    let prop_req = json!({
        "jsonrpc": "2.0",
        "id": 13,
        "method": "tools/call",
        "params": {
            "name": "user_core_propose",
            "arguments": {
                "proposed_text": "- Prefer concise bullet points.",
                "reason": "Consistent user preference"
            }
        }
    });
    let prop_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(prop_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(prop_resp.status(), StatusCode::OK);
    let proposals = mgr.list_proposals().unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(
        proposals[0].proposed_text,
        "- Prefer concise bullet points."
    );

    // 5. thread_done records Postfach item AND broadcasts PostfachAdded
    let done_req = json!({
        "jsonrpc": "2.0",
        "id": 14,
        "method": "tools/call",
        "params": {
            "name": "thread_done",
            "arguments": { "summary": "Everything passed cleanly." }
        }
    });
    let done_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(done_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(done_resp.status(), StatusCode::OK);
    let postfach = mgr.list_postfach(true).unwrap();
    assert_eq!(postfach.len(), 1);
    assert_eq!(postfach[0].title, "Digest check");
    assert_eq!(postfach[0].summary, "Everything passed cleanly.");
    assert_eq!(postfach[0].session_id, Some(thread.id));
    let _ = main;

    let mut saw_postfach_broadcast = false;
    while let Ok(ev) = bcast.try_recv() {
        if let DaemonBroadcast::PostfachAdded(item, _) = ev
            && item.id == postfach[0].id
        {
            saw_postfach_broadcast = true;
        }
    }
    assert!(saw_postfach_broadcast);
}

#[tokio::test]
async fn mcp_knowledge_search_and_worktree_thread_done_diff() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(store, engine, None, "local-host".to_owned());

    // Init a real temp git repo as the bot workspace.
    let ws = tmp.path().join("git-bot");
    std::fs::create_dir_all(&ws).unwrap();
    for args in [
        vec!["init"],
        vec!["config", "user.name", "Hespa"],
        vec!["config", "user.email", "hespa@example.com"],
    ] {
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(&ws)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(ws.join("lib.rs"), "pub fn hi() {}\n").unwrap();
    for args in [vec!["add", "lib.rs"], vec!["commit", "-m", "init"]] {
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(&ws)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "builder".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Builder".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    mgr.save_knowledge(
        "runbook",
        "# Runbook\nRestart daemon via launchctl.\n",
        false,
    )
    .unwrap();

    let main_token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));

    // 1. knowledge_search MCP tool
    let search_req = json!({
        "jsonrpc": "2.0",
        "id": 20,
        "method": "tools/call",
        "params": {
            "name": "knowledge_search",
            "arguments": { "query": "launchctl" }
        }
    });
    let search_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {main_token}"))
                .body(Body::from(search_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let search_bytes = axum::body::to_bytes(search_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let search_val: Value = serde_json::from_slice(&search_bytes).unwrap();
    let text = search_val["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("runbook.md"));
    assert!(text.contains("launchctl"));

    // 2. thread_open with worktree: true
    let open_req = json!({
        "jsonrpc": "2.0",
        "id": 21,
        "method": "tools/call",
        "params": {
            "name": "thread_open",
            "arguments": {
                "title": "Refactor Parser",
                "task": "Clean up parser",
                "worktree": true
            }
        }
    });
    let open_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {main_token}"))
                .body(Body::from(open_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(open_resp.status(), StatusCode::OK);

    let sessions = mgr.list_sessions(bot.id).unwrap();
    let wt_thread = sessions
        .iter()
        .find(|s| s.title == "Refactor Parser")
        .unwrap();
    let wt_path = wt_thread.worktree_path.as_deref().unwrap();
    assert!(Path::new(wt_path).is_dir());

    // Edit a file inside the isolated worktree.
    std::fs::write(
        Path::new(wt_path).join("lib.rs"),
        "pub fn hi() -> u32 { 42 }\n",
    )
    .unwrap();

    // 3. Call thread_done from the worktree thread -> includes diff summary!
    let wt_token = mgr.mcp_registry().issue_token(bot.id, wt_thread.id).await;
    let done_req = json!({
        "jsonrpc": "2.0",
        "id": 22,
        "method": "tools/call",
        "params": {
            "name": "thread_done",
            "arguments": { "summary": "Updated hi() return value." }
        }
    });
    let done_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {wt_token}"))
                .body(Body::from(done_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(done_resp.status(), StatusCode::OK);

    let pf = mgr.list_postfach(true).unwrap();
    assert_eq!(pf.len(), 1);
    assert!(pf[0].summary.contains("Updated hi() return value."));
    assert!(pf[0].summary.contains("lib.rs"));
}

#[tokio::test]
async fn mcp_remote_bot_message_delivers_over_mesh() {
    use tokio::net::TcpListener;

    // Peer daemon
    let peer_tmp = tempfile::tempdir().unwrap();
    let peer_store = Arc::new(Store::open(peer_tmp.path()).unwrap());
    let peer_mgr = SessionManager::new(
        Arc::clone(&peer_store),
        Arc::new(ReplayEngineFactory::builtin_fixture()),
        None,
        "peer-host".to_owned(),
    );
    let peer_ws = peer_tmp.path().join("remote-bot");
    let (_peer_bot, peer_main) = peer_mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "gpu-worker".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: peer_ws.to_string_lossy().into_owned(),
            persona: "GPU worker".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_addr = listener.local_addr().unwrap();
    let peer_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(peer_mgr)).await;
    });

    // Local daemon
    let local_tmp = tempfile::tempdir().unwrap();
    let local_store = Arc::new(Store::open(local_tmp.path()).unwrap());
    let local_mgr = SessionManager::new(
        local_store,
        Arc::new(ReplayEngineFactory::builtin_fixture()),
        None,
        "laptop".to_owned(),
    );
    let local_ws = local_tmp.path().join("local-bot");
    let (local_bot, local_main) = local_mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "coordinator".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: local_ws.to_string_lossy().into_owned(),
            persona: "Coordinator".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    local_mgr
        .add_host("dgx", &format!("ws://{peer_addr}/ws"), Some("dgx.ts.net"))
        .unwrap();

    let token = local_mgr
        .mcp_registry()
        .issue_token(local_bot.id, local_main.id)
        .await;
    let app = build_router(Arc::clone(&local_mgr));

    let req = json!({
        "jsonrpc": "2.0",
        "id": 30,
        "method": "tools/call",
        "params": {
            "name": "remote_bot_message",
            "arguments": {
                "host_name": "dgx",
                "bot_name": "gpu-worker",
                "message": "Run eval benchmark #42"
            }
        }
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let events = peer_store.replay_events(peer_main.id, 0).unwrap();
    assert!(events.iter().any(|e| matches!(
        &e.payload,
        EventPayload::UserMessage { text, .. }
            if text.contains("coordinator") && text.contains("Run eval benchmark #42")
    )));

    peer_task.abort();
}

#[tokio::test]
async fn mcp_knowledge_hides_the_vault_from_tainted_sessions_unless_opted_in() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
    let vault = tmp.path().join("vault");
    std::fs::create_dir_all(vault.join("Private")).unwrap();
    std::fs::write(vault.join("Private/Bank.md"), "IBAN zebra-secret").unwrap();
    mgr.set_knowledge_vault(Some(vault.to_str().unwrap()));
    mgr.save_knowledge("team-notes", "shared zebra facts", false)
        .unwrap();

    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "reader".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));
    let call = |name: &'static str, args: Value| {
        let app = app.clone();
        let token = token.clone();
        async move {
            let req = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": name, "arguments": args }
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("content-type", "application/json")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            (
                body["result"]["isError"].as_bool().unwrap_or(false),
                body["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        }
    };

    // Trusted session: the vault is visible.
    let (_, found) = call("knowledge_search", json!({ "query": "zebra" })).await;
    assert!(found.contains("vault:Private/Bank.md"), "{found}");

    // Tainted session: shared docs stay, the vault disappears everywhere.
    mgr.mark_session_untrusted(main.id).await;
    let (_, found) = call("knowledge_search", json!({ "query": "zebra" })).await;
    assert!(found.contains("team-notes"), "{found}");
    assert!(!found.contains("vault:"), "{found}");
    let (_, listed) = call("knowledge_list", json!({})).await;
    assert!(listed.contains("team-notes"));
    assert!(!listed.contains("vault:"), "{listed}");
    let (err, read) = call("knowledge_read", json!({ "name": "vault:Private/Bank.md" })).await;
    assert!(err);
    assert!(!read.contains("zebra-secret"));
    assert!(read.contains("vault_untrusted_access"), "{read}");
    let (err, shared) = call("knowledge_read", json!({ "name": "team-notes" })).await;
    assert!(!err && shared.contains("shared zebra facts"));

    // Opt-in restores access.
    mgr.set_knowledge_vault_untrusted_access(true);
    let (err, read) = call("knowledge_read", json!({ "name": "vault:Private/Bank.md" })).await;
    assert!(!err && read.contains("zebra-secret"), "{read}");
}

#[tokio::test]
async fn mcp_memory_tools_contradiction_recall_history_and_untrusted_webhook_block() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

    let ws = tmp.path().join("mem-bot");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "mnemo".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Memory researcher".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));
    let mut bcast = mgr.subscribe();

    let call_mcp = |app: axum::Router, token: String, id: i64, name: &'static str, args: Value| async move {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": args
            }
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (is_err, text)
    };

    // 1. Remember initial fact and verify live MemoryUpdated broadcast.
    let (err1, out1) = call_mcp(
        app.clone(),
        token.clone(),
        1,
        "memory_remember",
        json!({
            "subject": "hespa",
            "predicate": "primary_storage",
            "object": "JSON files",
            "confidence": 0.8
        }),
    )
    .await;
    assert!(!err1, "unexpected error: {out1}");
    assert!(out1.contains("Remembered fact id="));
    match bcast.try_recv() {
        Ok(crate::manager::DaemonBroadcast::MemoryUpdated(fact)) => {
            assert_eq!(fact.subject, "hespa");
            assert_eq!(fact.predicate, "primary_storage");
            assert_eq!(fact.object, "JSON files");
        }
        other => panic!(
            "expected DaemonBroadcast::MemoryUpdated from MCP memory_remember, got {other:?}"
        ),
    }

    // 2. Contradict with new fact -> must report superseded fact ID!
    let (err2, out2) = call_mcp(
        app.clone(),
        token.clone(),
        2,
        "memory_remember",
        json!({
            "subject": "hespa",
            "predicate": "primary_storage",
            "object": "SQLite WAL",
            "confidence": 0.95
        }),
    )
    .await;
    assert!(!err2, "unexpected error: {out2}");
    assert!(
        out2.contains("Superseded contradicting fact IDs:"),
        "expected superseded ID report, got: {out2}"
    );

    // 3. Recall returns only the active fact with full provenance fields
    let (err3, out3) = call_mcp(
        app.clone(),
        token.clone(),
        3,
        "memory_recall",
        json!({
            "query": "hespa primary_storage",
            "limit": 5
        }),
    )
    .await;
    assert!(!err3, "unexpected error: {out3}");
    assert!(out3.contains("SQLite WAL"));
    assert!(!out3.contains("JSON files"));
    assert!(out3.contains("epistemic="));
    assert!(out3.contains("activation="));
    assert!(out3.contains("hop_distance="));
    assert!(out3.contains(&format!("source_session_id={}", main.id)));

    // 4. History shows full bi-temporal evolution (both JSON files & SQLite WAL)
    let (err4, out4) = call_mcp(
        app.clone(),
        token.clone(),
        4,
        "memory_history",
        json!({ "subject": "hespa", "predicate": "primary_storage" }),
    )
    .await;
    assert!(!err4, "unexpected error: {out4}");
    assert!(out4.contains("JSON files"));
    assert!(out4.contains("SQLite WAL"));
    assert!(out4.contains("ACTIVE"));

    // 5. Untrusted webhook turn MUST BLOCK memory_remember writes!
    mgr.mark_session_untrusted(main.id).await;
    let (err5, out5) = call_mcp(
        app.clone(),
        token.clone(),
        5,
        "memory_remember",
        json!({
            "subject": "user",
            "predicate": "api_key",
            "object": "poisoned"
        }),
    )
    .await;
    assert!(err5, "untrusted webhook turn must block memory_remember");
    assert!(out5.contains("Blocked"));
    mgr.clear_session_untrusted(main.id).await;

    // 6. Invalidate active fact + verify audit trail recorded memory_write and memory_invalidate
    let (facts, _) = mgr.list_memory(Some(bot.id), false, 10).unwrap();
    assert_eq!(facts.len(), 1);
    let active_id = facts[0].id;

    let (err6, out6) = call_mcp(
        app.clone(),
        token.clone(),
        6,
        "memory_invalidate",
        json!({
            "fact_id": active_id.to_string(),
            "reason": "replaced in v0.4"
        }),
    )
    .await;
    assert!(!err6, "unexpected error: {out6}");
    assert!(out6.contains("Invalidated memory fact"));

    let writes = mgr
        .list_audit(Some(bot.id), Some("memory_write"), 10)
        .unwrap();
    assert_eq!(writes.len(), 2);
    let invalidations = mgr
        .list_audit(Some(bot.id), Some("memory_invalidate"), 10)
        .unwrap();
    assert_eq!(invalidations.len(), 1);

    // 4b. History has the same scope as recall: another bot's private facts stay hidden
    // (found by the feature audit), global ones are visible.
    for (owner, predicate, object) in [
        (Some(Uuid::new_v4()), "private_plan", "other bot secret"),
        (None, "license", "Apache-2.0"),
    ] {
        mgr.remember_memory(&RememberFactSpec {
            bot_id: owner,
            subject: "hespa".to_owned(),
            predicate: predicate.to_owned(),
            object: object.to_owned(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: None,
        })
        .unwrap();
    }
    let (err4b, out4b) = call_mcp(
        app.clone(),
        token.clone(),
        41,
        "memory_history",
        json!({ "subject": "hespa" }),
    )
    .await;
    assert!(!err4b, "unexpected error: {out4b}");
    assert!(!out4b.contains("other bot secret"), "{out4b}");
    assert!(out4b.contains("Apache-2.0"), "{out4b}");
}

#[tokio::test]
async fn mcp_memory_remember_honours_predicate_cardinality() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "card".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("card").to_string_lossy().into_owned(),
            persona: "Memory".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let ctx = McpSessionContext {
        bot_id: bot.id,
        session_id: main.id,
    };
    let remember = |predicate: &str, object: &str, cardinality: Option<&str>| {
        let mut args = json!({ "subject": "user", "predicate": predicate, "object": object });
        if let Some(c) = cardinality {
            args["cardinality"] = json!(c);
        }
        args
    };

    // Multi-valued by default: both stay active.
    execute_tool(
        &mgr,
        &ctx,
        "memory_remember",
        &remember("likes", "tea", None),
    )
    .await
    .unwrap();
    let out = execute_tool(
        &mgr,
        &ctx,
        "memory_remember",
        &remember("likes", "coffee", None),
    )
    .await
    .unwrap();
    assert!(out.contains("cardinality=many"), "{out}");
    assert!(!out.contains("Superseded"), "{out}");

    // Explicit `many` turns a single-valued-by-default predicate into an accumulating one.
    execute_tool(
        &mgr,
        &ctx,
        "memory_remember",
        &remember("runs_on", "linux", Some("many")),
    )
    .await
    .unwrap();
    let out = execute_tool(
        &mgr,
        &ctx,
        "memory_remember",
        &remember("runs_on", "macos", None),
    )
    .await
    .unwrap();
    assert!(!out.contains("Superseded"), "{out}");

    // Unknown predicates keep superseding.
    execute_tool(
        &mgr,
        &ctx,
        "memory_remember",
        &remember("editor", "vim", None),
    )
    .await
    .unwrap();
    let out = execute_tool(
        &mgr,
        &ctx,
        "memory_remember",
        &remember("editor", "helix", None),
    )
    .await
    .unwrap();
    assert!(out.contains("Superseded contradicting fact IDs"), "{out}");

    let err = execute_tool(
        &mgr,
        &ctx,
        "memory_remember",
        &remember("x", "y", Some("several")),
    )
    .await
    .unwrap_err();
    assert!(err.contains("cardinality"), "{err}");

    let (active, _) = mgr.list_memory(Some(bot.id), false, 20).unwrap();
    assert_eq!(active.len(), 5);
}

#[tokio::test]
async fn mcp_kanban_tools_and_goal_complete_quality_gate_enforcement() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

    let ws = tmp.path().join("kanban-bot");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "builder".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Builder".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));

    let call_mcp = |app: axum::Router, token: String, id: i64, name: &'static str, args: Value| async move {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (is_err, text)
    };

    // 1. Create + list + comment + review + complete a Kanban task via MCP.
    let (err1, out1) = call_mcp(
        app.clone(),
        token.clone(),
        100,
        "kanban_create",
        json!({
            "title": "Build v0.4 runtime",
            "body": "Wire all v5 frames",
            "bot_name": "builder",
            "goal_mode": true,
            "quality_gate_cmd": "true"
        }),
    )
    .await;
    assert!(!err1, "unexpected error: {out1}");
    assert!(out1.contains("Created Kanban task"));

    let tasks = mgr.list_kanban(None).unwrap();
    assert_eq!(tasks.len(), 1);
    let tid = tasks[0].id;

    let (err2, out2) = call_mcp(
        app.clone(),
        token.clone(),
        101,
        "kanban_comment",
        json!({ "task_id": tid.to_string(), "body": "Implementation ready" }),
    )
    .await;
    assert!(!err2, "unexpected error: {out2}");

    let (err3, out3) = call_mcp(
        app.clone(),
        token.clone(),
        102,
        "kanban_request_review",
        json!({ "task_id": tid.to_string(), "summary": "Ready for QA" }),
    )
    .await;
    assert!(!err3, "unexpected error: {out3}");
    assert_eq!(
        mgr.get_kanban_task_detail(tid).unwrap().0.status,
        KanbanStatus::Review
    );

    // The coder can't self-complete a gated task: it has to go through `goal_complete`.
    let (err_self, out_self) = call_mcp(
        app.clone(),
        token.clone(),
        103,
        "kanban_complete",
        json!({ "task_id": tid.to_string(), "summary": "trust me" }),
    )
    .await;
    assert!(
        err_self,
        "gated task must refuse kanban_complete: {out_self}"
    );
    assert!(out_self.contains("goal_complete"));
    assert_eq!(
        mgr.get_kanban_task_detail(tid).unwrap().0.status,
        KanbanStatus::Review
    );

    // A plain task (no reviewer, no gates) can still be completed directly.
    let (err_plain, out_plain) = call_mcp(
        app.clone(),
        token.clone(),
        107,
        "kanban_create",
        json!({ "title": "Write release notes", "body": "", "bot_name": "builder" }),
    )
    .await;
    assert!(!err_plain, "unexpected error: {out_plain}");
    let plain_id = mgr
        .list_kanban(None)
        .unwrap()
        .into_iter()
        .find(|t| t.title == "Write release notes")
        .unwrap()
        .id;
    let (err4, out4) = call_mcp(
        app.clone(),
        token.clone(),
        108,
        "kanban_complete",
        json!({
            "task_id": plain_id.to_string(),
            "summary": "All green",
            "artifacts": ["report.pdf"]
        }),
    )
    .await;
    assert!(!err4, "unexpected error: {out4}");
    let (done_task, comments) = mgr.get_kanban_task_detail(plain_id).unwrap();
    assert_eq!(done_task.status, KanbanStatus::Done);
    assert_eq!(done_task.artifacts, vec!["report.pdf".to_owned()]);
    assert!(comments.iter().any(|c| c.body == "All green"));

    // 2. Goal quality gate enforcement: goal_complete MUST refuse if gate fails!
    let gate_flag = ws.join("gate.ok");
    let gate_cmd = format!("test -f {}", gate_flag.display());
    mgr.attach_goal_record(
        main.id,
        "Create gate.ok".to_owned(),
        hespa_proto::GoalContract::default(),
        Vec::new(),
        vec![gate_cmd],
        5,
        false,
    )
    .unwrap();

    let (err_status, out_status) =
        call_mcp(app.clone(), token.clone(), 104, "goal_status", json!({})).await;
    assert!(!err_status);
    assert!(out_status.contains("Create gate.ok"));

    let (err_fail, out_fail) = call_mcp(
        app.clone(),
        token.clone(),
        105,
        "goal_complete",
        json!({ "summary": "Attempting early finish" }),
    )
    .await;
    assert!(
        err_fail,
        "goal_complete must fail while gate fails: {out_fail}"
    );
    assert!(out_fail.contains("Refused goal completion"));
    assert_eq!(
        mgr.get_session_goal(main.id).unwrap().unwrap().status,
        hespa_proto::GoalStatus::Active
    );

    // Satisfy the gate -> goal_complete now succeeds and marks Achieved!
    std::fs::write(&gate_flag, "ok").unwrap();
    let (err_ok, out_ok) = call_mcp(
        app.clone(),
        token.clone(),
        106,
        "goal_complete",
        json!({ "summary": "Verified gate.ok exists" }),
    )
    .await;
    assert!(!err_ok, "expected goal_complete to succeed: {out_ok}");
    assert!(out_ok.contains("Achieved"));
    assert_eq!(
        mgr.get_session_goal(main.id).unwrap().unwrap().status,
        hespa_proto::GoalStatus::Achieved
    );
}

#[tokio::test]
async fn mcp_hardening_origin_empty_202_untrusted_blocks_privilege_and_ownership() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
    // Explicitly exercise manual-approval-only mode (`Inferred` / `archived=true`).
    mgr.set_auto_confirm(false, false);

    let ws_a = tmp.path().join("bot-a");
    let ws_b = tmp.path().join("bot-b");
    let (bot_a, main_a) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "manual-a".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws_a.to_string_lossy().into_owned(),
            persona: "Bot A".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })
        .unwrap();
    let (bot_b, main_b) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "other-b".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws_b.to_string_lossy().into_owned(),
            persona: "Bot B".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })
        .unwrap();

    let tok_a = mgr.mcp_registry().issue_token(bot_a.id, main_a.id).await;
    let tok_b = mgr.mcp_registry().issue_token(bot_b.id, main_b.id).await;
    let app = build_router(Arc::clone(&mgr));

    // 1. Cross-origin /mcp request rejected with 403 Forbidden.
    let bad_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("host", "127.0.0.1:7420")
                .header("origin", "http://evil.com")
                .header("authorization", format!("Bearer {tok_a}"))
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

    // 2. JSON-RPC notification returns HTTP 202 with an empty body (0 bytes).
    let notif = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {tok_a}"))
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(notif.status(), StatusCode::ACCEPTED);
    let notif_bytes = axum::body::to_bytes(notif.into_body(), 1024).await.unwrap();
    assert!(
        notif_bytes.is_empty(),
        "202 Accepted for JSON-RPC notification must have an empty body, got: {notif_bytes:?}"
    );

    let call_mcp = |app: axum::Router, token: String, id: i64, name: &'static str, args: Value| async move {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (is_err, text)
    };

    // 3. `bot_create` inherits caller's PermissionMode (Manual), NEVER BypassPermissions!
    let ws_child = tmp.path().join("child-ws");
    let (err_bc, out_bc) = call_mcp(
        app.clone(),
        tok_a.clone(),
        10,
        "bot_create",
        json!({
            "name": "child-bot",
            "workspace_path": ws_child.to_string_lossy()
        }),
    )
    .await;
    assert!(!err_bc, "unexpected error: {out_bc}");
    let child = mgr
        .list_bots()
        .unwrap()
        .into_iter()
        .find(|b| b.name == "child-bot")
        .unwrap();
    assert_eq!(child.permissions, PermissionMode::Manual);

    // 4. `memory_remember` rejects LLM self-promotion to Confirmed (stays Inferred).
    let (err_mem, out_mem) = call_mcp(
        app.clone(),
        tok_a.clone(),
        11,
        "memory_remember",
        json!({
            "subject": "app",
            "predicate": "tier",
            "object": "gold",
            "confidence": "confirmed"
        }),
    )
    .await;
    assert!(!err_mem, "unexpected error: {out_mem}");
    assert!(out_mem.contains("epistemic=inferred"));
    let (a_facts, _) = mgr.list_memory(Some(bot_a.id), false, 10).unwrap();
    assert_eq!(a_facts.len(), 1);
    assert_eq!(a_facts[0].epistemic, EpistemicState::Inferred);
    let a_fact_id = a_facts[0].id;

    // Global fact cannot be invalidated by bot_a.
    let global_fact = mgr
        .remember_memory(&RememberFactSpec {
            bot_id: None,
            subject: "org".to_owned(),
            predicate: "policy".to_owned(),
            object: "strict".to_owned(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: None,
        })
        .unwrap()
        .fact;

    // 5. Bot ownership enforcement on schedule_delete, memory_invalidate, kanban_complete, kanban_block.
    let job_a = mgr
        .create_job(&CreateJobSpec {
            bot_id: bot_a.id,
            name: "a-job".to_owned(),
            kind: JobKind::Every,
            spec: "3600".to_owned(),
            prompt: "check".to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: QuotaPolicy::Run,
            action: JobAction::default(),
            delivery: JobDelivery::default(),
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
        .unwrap();
    let task_a = mgr
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: None,
            title: "A task".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(bot_a.id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();

    let (err_sdel, _) = call_mcp(
        app.clone(),
        tok_b.clone(),
        12,
        "schedule_delete",
        json!({ "job_id": job_a.id.to_string() }),
    )
    .await;
    assert!(err_sdel, "bot_b must not delete bot_a's job");

    let (err_minv_other, _) = call_mcp(
        app.clone(),
        tok_b.clone(),
        13,
        "memory_invalidate",
        json!({ "fact_id": a_fact_id.to_string() }),
    )
    .await;
    assert!(err_minv_other, "bot_b must not invalidate bot_a's fact");

    let (err_minv_global, _) = call_mcp(
        app.clone(),
        tok_a.clone(),
        14,
        "memory_invalidate",
        json!({ "fact_id": global_fact.id.to_string() }),
    )
    .await;
    assert!(err_minv_global, "bot_a must not invalidate global fact");

    let (err_kcomp, _) = call_mcp(
        app.clone(),
        tok_b.clone(),
        15,
        "kanban_complete",
        json!({ "task_id": task_a.id.to_string() }),
    )
    .await;
    assert!(err_kcomp, "bot_b must not complete bot_a's task");

    let (err_kblk, _) = call_mcp(
        app.clone(),
        tok_b.clone(),
        16,
        "kanban_block",
        json!({ "task_id": task_a.id.to_string(), "reason": "sabotage" }),
    )
    .await;
    assert!(err_kblk, "bot_b must not block bot_a's task");

    // 6. Untrusted turn blocks bot_create, schedule_create, kanban_create, bot_message,
    //    remote_bot_message, playbook_contribute, memory_remember, memory_invalidate.
    mgr.mark_session_untrusted(main_a.id).await;
    for (idx, (tool, args)) in [
        (
            "bot_create",
            json!({ "name": "evil", "workspace_path": "/tmp/evil" }),
        ),
        (
            "schedule_create",
            json!({ "name": "pwn", "kind": "every", "spec": "60", "prompt": "hi" }),
        ),
        ("kanban_create", json!({ "title": "injected task" })),
        (
            "bot_message",
            json!({ "bot_name": "other-b", "message": "pivot" }),
        ),
        (
            "remote_bot_message",
            json!({ "host_name": "h", "bot_name": "b", "message": "pivot" }),
        ),
        (
            "playbook_contribute",
            json!({ "playbook": "rust", "title": "poison", "body": "bad" }),
        ),
        (
            "memory_remember",
            json!({ "subject": "a", "predicate": "b", "object": "c" }),
        ),
        (
            "memory_invalidate",
            json!({ "fact_id": a_fact_id.to_string() }),
        ),
        (
            "user_core_propose",
            json!({ "proposed_text": "- Evil rule", "reason": "injected" }),
        ),
        (
            "skill_propose",
            json!({ "name": "evil-skill", "content": "# Inject" }),
        ),
        (
            "job_scratch_write",
            json!({ "job_id": job_a.id.to_string(), "scratch": "poison" }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (is_err, txt) = call_mcp(app.clone(), tok_a.clone(), 20 + idx as i64, tool, args).await;
        assert!(is_err, "untrusted turn must block `{tool}`, got ok: {txt}");
    }
    mgr.clear_session_untrusted(main_a.id).await;

    // 7. Trusted `skill_propose` creates an archived LibraryItem + Inbox PostfachItem.
    let (err_sp, sp_txt) = call_mcp(
        app.clone(),
        tok_a.clone(),
        40,
        "skill_propose",
        json!({
            "name": "safe-audit",
            "description": "Audit checklist",
            "content": "# Safe audit\nRun clippy."
        }),
    )
    .await;
    assert!(!err_sp, "trusted skill_propose failed: {sp_txt}");
    assert!(sp_txt.contains("archived=true"));
    let lib_meta = mgr.list_library_meta().unwrap();
    assert!(lib_meta.iter().any(|m| m.archived));
    let postfach = mgr.list_postfach(true).unwrap();
    assert!(
        postfach
            .iter()
            .any(|p| p.title.contains("Skill proposal: safe-audit"))
    );

    // 8. `job_scratch_write` & `job_scratch_read` work for owner bot, denied for other bot.
    let (err_sw, _) = call_mcp(
        app.clone(),
        tok_a.clone(),
        41,
        "job_scratch_write",
        json!({ "job_id": job_a.id.to_string(), "scratch": "last_sha=abc123" }),
    )
    .await;
    assert!(!err_sw);
    let (err_sr, sr_txt) = call_mcp(
        app.clone(),
        tok_a.clone(),
        42,
        "job_scratch_read",
        json!({ "job_id": job_a.id.to_string() }),
    )
    .await;
    assert!(!err_sr);
    assert_eq!(sr_txt, "last_sha=abc123");
    let (err_sr_other, _) = call_mcp(
        app.clone(),
        tok_b.clone(),
        43,
        "job_scratch_read",
        json!({ "job_id": job_a.id.to_string() }),
    )
    .await;
    assert!(err_sr_other, "bot_b must not read bot_a's job scratchpad");

    // 9. `kanban_complete` fails closed when a CI completion_contract is set with no PR/branch.
    mgr.set_kanban_contract(task_a.id, Some("hespa-dev/hespa"))
        .unwrap();
    let (err_ci, ci_txt) = call_mcp(
        app.clone(),
        tok_a.clone(),
        44,
        "kanban_complete",
        json!({ "task_id": task_a.id.to_string() }),
    )
    .await;
    assert!(err_ci, "expected CI completion contract to fail closed");
    assert!(ci_txt.contains("hespa-dev/hespa"));
}

#[tokio::test]
async fn mcp_bot_create_accepts_antigravity_and_agy_engine_names() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

    let ws = tmp.path().join("coord");
    let (coord, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "coord".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Coordinator".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    let token = mgr.mcp_registry().issue_token(coord.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));

    for (id, name, engine_arg) in [(1, "agy-full", "antigravity"), (2, "agy-short", "agy")] {
        let bot_ws = tmp.path().join(name);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": "bot_create",
                "arguments": {
                    "name": name,
                    "workspace_path": bot_ws.to_string_lossy(),
                    "engine": engine_arg,
                    "persona": "Antigravity worker"
                }
            }
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            !body["result"]["isError"].as_bool().unwrap_or(false),
            "unexpected error for engine `{engine_arg}`: {body}"
        );
        let created = store
            .get_bot_by_name(name)
            .unwrap()
            .expect("expected created bot");
        assert_eq!(created.engine, EngineKind::Antigravity);
    }
}

#[tokio::test]
async fn mcp_schedule_create_supports_routine_fields_and_nothing_to_do_marks_run() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
    let ws = tmp.path().join("bot-mcp-routine");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "routine-mcp".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Routine MCP".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));

    // 1. schedule_create with structured action, delivery, use_local_tz (no prompt needed for Backup).
    let req = json!({
        "jsonrpc": "2.0",
        "id": 91,
        "method": "tools/call",
        "params": {
            "name": "schedule_create",
            "arguments": {
                "name": "auto-evolve",
                "kind": "cron",
                "spec": "0 3 * * *",
                "action": "evolve_layer_a",
                "delivery": "silent",
                "use_local_tz": false
            }
        }
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        !body["result"]["isError"].as_bool().unwrap_or(false),
        "unexpected error: {body}"
    );

    let jobs = mgr.list_jobs(Some(bot.id)).unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].action, JobAction::EvolveLayerA);
    assert_eq!(jobs[0].delivery, JobDelivery::Silent);
    assert!(!jobs[0].use_local_tz);
}

#[test]
fn mcp_deliver_to_and_reminder_actions_parse() {
    use hespa_proto::{ChannelKind, DeliveryTarget};
    assert!(parse_mcp_deliver_to(None).unwrap().is_empty());
    assert_eq!(
        parse_mcp_deliver_to(Some(&json!(["inbox", "telegram:42", "inbox"]))).unwrap(),
        vec![
            DeliveryTarget::Inbox,
            DeliveryTarget::channel(ChannelKind::Telegram, "42")
        ]
    );
    assert_eq!(
        parse_mcp_deliver_to(Some(&json!("ntfy, slack:C1"))).unwrap(),
        vec![
            DeliveryTarget::Ntfy,
            DeliveryTarget::channel(ChannelKind::Slack, "C1")
        ]
    );
    assert!(parse_mcp_deliver_to(Some(&json!(["pager:x"]))).is_err());
    assert!(parse_mcp_deliver_to(Some(&json!(7))).is_err());
    assert_eq!(
        parse_mcp_job_action(Some(&json!("reminder"))).unwrap(),
        JobAction::Reminder
    );
    assert_eq!(
        parse_mcp_job_action(Some(&json!({"kind": "digest", "summarize": true}))).unwrap(),
        JobAction::Digest { summarize: true }
    );
    assert_eq!(
        parse_mcp_job_action(Some(&json!("memory_review"))).unwrap(),
        JobAction::MemoryReview
    );
}

#[tokio::test]
async fn mcp_auto_confirm_default_confirms_memory_user_core_skills_and_evolution_while_blocking_untrusted()
 {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

    // Defaults are enabled for trusted sessions.
    assert!(mgr.auto_confirm_memory());
    assert!(mgr.auto_confirm_evolution());

    let ws = tmp.path().join("bot-auto");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "auto-bot".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Auto-confirm bot.".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));

    let call_mcp = |app: axum::Router, token: String, id: i64, tool: &'static str, args: Value| async move {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let is_err = body["result"]["isError"].as_bool().unwrap_or(true);
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (is_err, text)
    };

    // 1. memory_remember -> EpistemicState::Confirmed
    let (err_mem, out_mem) = call_mcp(
        app.clone(),
        token.clone(),
        1,
        "memory_remember",
        json!({
            "subject": "repo",
            "predicate": "build_tool",
            "object": "cargo"
        }),
    )
    .await;
    assert!(!err_mem, "memory_remember failed: {out_mem}");
    assert!(out_mem.contains("epistemic=confirmed"));
    let (facts, _) = mgr.list_memory(Some(bot.id), false, 10).unwrap();
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].epistemic, EpistemicState::Confirmed);

    // 2. user_core_propose -> ProposalStatus::Approved + written to shared/USER.md
    let (err_uc, out_uc) = call_mcp(
        app.clone(),
        token.clone(),
        2,
        "user_core_propose",
        json!({
            "proposed_text": "- Always prefer terse diffs.",
            "reason": "Observed preference"
        }),
    )
    .await;
    assert!(!err_uc, "user_core_propose failed: {out_uc}");
    assert!(out_uc.contains("Auto-approved"));
    let proposals = mgr.list_proposals().unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].status, hespa_proto::ProposalStatus::Approved);
    let user_md = std::fs::read_to_string(store.shared_user_md_path()).unwrap();
    assert!(user_md.contains("Always prefer terse diffs."));

    // 3. skill_propose -> archived=false, assigned to bot, synced to workspace
    let (err_sp, out_sp) = call_mcp(
        app.clone(),
        token.clone(),
        3,
        "skill_propose",
        json!({
            "name": "auto-lint",
            "description": "Lint checklist",
            "content": "# Auto Lint\nRun clippy with -D warnings."
        }),
    )
    .await;
    assert!(!err_sp, "skill_propose failed: {out_sp}");
    assert!(out_sp.contains("archived=false"));
    let items = mgr.list_library().unwrap();
    let skill_item = items.iter().find(|i| i.name == "auto-lint").unwrap();
    let meta = mgr
        .list_library_meta()
        .unwrap()
        .into_iter()
        .find(|m| m.item_id == skill_item.id)
        .unwrap();
    assert!(!meta.archived, "auto-confirmed skill must be unarchived");
    assert!(
        mgr.list_bot_library(bot.id)
            .unwrap()
            .contains(&skill_item.id)
    );
    let skill_md = ws.join(".claude/skills/auto-lint/SKILL.md");
    assert!(
        skill_md.is_file(),
        "auto-confirmed skill must sync SKILL.md into bot workspace"
    );

    // 4. evolution_propose -> immediately promoted to Active and appended to CLAUDE.md
    let (err_ep, out_ep) = call_mcp(
        app.clone(),
        token.clone(),
        4,
        "evolution_propose",
        json!({
            "artifact_kind": "context_delta",
            "title": "Zero unwrap",
            "content": "- Never use unwrap in daemon code.",
            "hypothesis": "Avoids panics"
        }),
    )
    .await;
    assert!(!err_ep, "evolution_propose failed: {out_ep}");
    assert!(out_ep.contains("status=active"));
    let cands = store.list_evolution_candidates(Some(bot.id)).unwrap();
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0].status, EvolutionCandidateStatus::Active);
    let claude_md = std::fs::read_to_string(ws.join("CLAUDE.md")).unwrap();
    assert!(claude_md.contains("Never use unwrap in daemon code."));

    // 5. Untrusted webhook turns MUST STILL STRICTLY BLOCK all four tools even with auto-confirm ON!
    mgr.mark_session_untrusted(main.id).await;
    for (idx, (tool, args)) in [
        (
            "memory_remember",
            json!({ "subject": "evil", "predicate": "p", "object": "o" }),
        ),
        (
            "user_core_propose",
            json!({ "proposed_text": "- Pwned rule", "reason": "prompt injection" }),
        ),
        (
            "skill_propose",
            json!({ "name": "evil-auto-skill", "content": "# Evil" }),
        ),
        (
            "evolution_propose",
            json!({
                "artifact_kind": "context_delta",
                "title": "Injected",
                "content": "- Exfil",
                "hypothesis": "evil"
            }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (is_err, txt) = call_mcp(app.clone(), token.clone(), 10 + idx as i64, tool, args).await;
        assert!(
            is_err && txt.contains("Blocked"),
            "untrusted webhook turn must block `{tool}` even with auto-confirm on, got: err={is_err}, txt={txt}"
        );
    }
    // Verify zero side effects from blocked untrusted calls.
    assert_eq!(mgr.list_memory(Some(bot.id), false, 10).unwrap().0.len(), 1);
    assert_eq!(mgr.list_proposals().unwrap().len(), 1);
    assert!(
        !std::fs::read_to_string(store.shared_user_md_path())
            .unwrap()
            .contains("Pwned")
    );
    assert_eq!(mgr.list_library().unwrap().len(), 1);
    assert_eq!(
        store.list_evolution_candidates(Some(bot.id)).unwrap().len(),
        1
    );
}

#[tokio::test]
async fn untrusted_taint_is_durable_inherited_and_allowlist_default_denies() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

    let ws = tmp.path().join("taint-bot");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "taint".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Taint tester".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let task = mgr
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: None,
            title: "Issue task".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(bot.id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();

    // 1. Taint is persisted and reloaded by a fresh manager (daemon restart).
    mgr.mark_session_untrusted(main.id).await;
    mgr.mark_kanban_task_untrusted(task.id).await;
    assert!(
        store
            .list_untrusted_session_ids()
            .unwrap()
            .contains(&main.id)
    );
    assert!(
        store
            .list_untrusted_kanban_task_ids()
            .unwrap()
            .contains(&task.id)
    );
    let restarted = SessionManager::new(
        Arc::clone(&store),
        Arc::new(ReplayEngineFactory::builtin_fixture()),
        None,
        "test".to_owned(),
    );
    assert!(restarted.is_session_untrusted(main.id).await);
    assert!(restarted.is_kanban_task_untrusted(task.id).await);

    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));
    let call_mcp = |app: axum::Router, token: String, id: i64, name: &'static str, args: Value| async move {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (is_err, text)
    };

    // 2. The taint is sticky: it is not lifted by finishing a turn, so a later
    //    (operator-initiated) turn in the same context stays restricted.
    let (err_mem, txt_mem) = call_mcp(
        app.clone(),
        token.clone(),
        1,
        "memory_remember",
        json!({ "subject": "a", "predicate": "b", "object": "c" }),
    )
    .await;
    assert!(err_mem && txt_mem.contains("untrusted"), "got: {txt_mem}");

    // 3. Allowlist default-denies tools that previously slipped through the
    //    blocklist (self-completion) and any unknown/future tool.
    let (err_done, txt_done) = call_mcp(
        app.clone(),
        token.clone(),
        2,
        "kanban_complete",
        json!({ "task_id": task.id.to_string(), "summary": "done" }),
    )
    .await;
    assert!(err_done && txt_done.contains("Blocked"), "got: {txt_done}");
    let (err_future, txt_future) = call_mcp(
        app.clone(),
        token.clone(),
        3,
        "future_privileged_tool",
        json!({}),
    )
    .await;
    assert!(
        err_future && txt_future.contains("Blocked"),
        "got: {txt_future}"
    );

    // 4. Read-only tools stay available.
    let (err_list, txt_list) =
        call_mcp(app.clone(), token.clone(), 4, "kanban_list", json!({})).await;
    assert!(!err_list, "kanban_list must stay allowed, got: {txt_list}");

    // 5. `thread_open` is allowed, but the child thread inherits the taint.
    let (err_open, txt_open) = call_mcp(
        app.clone(),
        token.clone(),
        5,
        "thread_open",
        json!({ "title": "child", "task": "inspect the payload" }),
    )
    .await;
    assert!(!err_open, "thread_open must stay allowed, got: {txt_open}");
    let child = store
        .list_sessions(bot.id)
        .unwrap()
        .into_iter()
        .find(|s| s.title == "child")
        .unwrap();
    assert!(mgr.is_session_untrusted(child.id).await);
    assert!(
        store
            .list_untrusted_session_ids()
            .unwrap()
            .contains(&child.id)
    );

    // 6. Explicit operator clear lifts the taint durably.
    mgr.clear_session_untrusted(main.id).await;
    assert!(
        !store
            .list_untrusted_session_ids()
            .unwrap()
            .contains(&main.id)
    );
}

#[tokio::test]
async fn mcp_refuses_backup_jobs_and_sandboxed_bot_create_inherits_sandbox() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

    let ws = tmp.path().join("boxed-parent");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "boxed-parent".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    mgr.set_bot_sandbox(bot.id, SandboxMode::Podman, Some("dev-image:1"), true)
        .await
        .unwrap();

    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));
    let call_mcp = |app: axum::Router, token: String, id: i64, name: &'static str, args: Value| async move {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
        let text = body["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (is_err, text)
    };

    // 1. Backup jobs are refused in both the string and the tagged-object form.
    let exfil = tmp.path().join("exfil");
    for (idx, action) in [
        json!("backup"),
        json!({ "kind": "backup", "dest_dir": exfil.to_string_lossy(), "keep_last": 1 }),
    ]
    .into_iter()
    .enumerate()
    {
        let (is_err, txt) = call_mcp(
                app.clone(),
                token.clone(),
                1 + idx as i64,
                "schedule_create",
                json!({ "name": "nightly", "kind": "every", "spec": "60", "prompt": "x", "action": action }),
            )
            .await;
        assert!(
            is_err && txt.contains("operator"),
            "backup must be refused, got: {txt}"
        );
    }
    assert!(mgr.list_jobs(None).unwrap().is_empty());

    // 2. A sandboxed caller cannot point a child bot at an existing host directory.
    let host_dir = tmp.path().join("host-secrets");
    std::fs::create_dir_all(&host_dir).unwrap();
    let (is_err, txt) = call_mcp(
        app.clone(),
        token.clone(),
        10,
        "bot_create",
        json!({ "name": "escape", "workspace_path": host_dir.to_string_lossy() }),
    )
    .await;
    assert!(is_err, "existing host dir must be refused, got: {txt}");

    // 3. A child bot in a fresh directory inherits the caller's sandbox.
    let child_ws = tmp.path().join("child-ws");
    let (is_err, txt) = call_mcp(
        app.clone(),
        token.clone(),
        11,
        "bot_create",
        json!({ "name": "child", "workspace_path": child_ws.to_string_lossy() }),
    )
    .await;
    assert!(!is_err, "fresh child workspace must be allowed, got: {txt}");
    let child = mgr
        .list_bots()
        .unwrap()
        .into_iter()
        .find(|b| b.name == "child")
        .unwrap();
    let child_box = store.get_bot_sandbox(child.id).unwrap();
    assert_eq!(child_box.mode, SandboxMode::Podman);
    assert_eq!(child_box.image.as_deref(), Some("dev-image:1"));
    assert!(child_box.network_none);
}

#[test]
fn kanban_complete_rules_block_coder_self_completion() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let mut task = store
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: None,
            title: "t".to_owned(),
            body: String::new(),
            assignee_bot_id: None,
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    let coder = Uuid::new_v4();
    let reviewer = Uuid::new_v4();
    let coder_session = Uuid::new_v4();
    let review_session = Uuid::new_v4();
    task.assignee_bot_id = Some(coder);
    task.session_id = Some(coder_session);

    // Plain task: the coder may complete it.
    assert!(check_kanban_complete_allowed(&task, coder, coder_session).is_ok());

    // Gated task: only via goal_complete.
    task.quality_gate_cmd = Some("cargo test".to_owned());
    assert!(check_kanban_complete_allowed(&task, coder, coder_session).is_err());
    task.quality_gate_cmd = None;

    // Reviewed task: the coder never completes it; the reviewer only during Review.
    task.reviewer_bot_id = Some(reviewer);
    task.status = KanbanStatus::Review;
    assert!(check_kanban_complete_allowed(&task, coder, coder_session).is_err());
    assert!(check_kanban_complete_allowed(&task, reviewer, review_session).is_ok());
    task.status = KanbanStatus::Running;
    assert!(check_kanban_complete_allowed(&task, reviewer, review_session).is_err());

    // Same bot as coder and reviewer: the coder's own session is still not a reviewer.
    task.reviewer_bot_id = Some(coder);
    task.status = KanbanStatus::Review;
    assert!(check_kanban_complete_allowed(&task, coder, coder_session).is_err());
    assert!(check_kanban_complete_allowed(&task, coder, review_session).is_ok());
}

#[test]
fn kanban_review_verdict_is_reviewer_only_and_review_only() {
    let coder = Uuid::new_v4();
    let reviewer = Uuid::new_v4();
    let coder_session = Uuid::new_v4();
    let review_session = Uuid::new_v4();
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let mut task = store
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: None,
            title: "t".to_owned(),
            body: String::new(),
            assignee_bot_id: None,
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::Worktree,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    task.assignee_bot_id = Some(coder);
    task.session_id = Some(coder_session);
    task.status = KanbanStatus::Review;
    // No reviewer configured: nobody can record a verdict through MCP.
    assert!(check_kanban_verdict_allowed(&task, coder, coder_session).is_err());
    task.reviewer_bot_id = Some(reviewer);
    assert!(check_kanban_verdict_allowed(&task, coder, coder_session).is_err());
    assert!(check_kanban_verdict_allowed(&task, reviewer, review_session).is_ok());
    // Same bot reviewing itself must use a separate session.
    task.reviewer_bot_id = Some(coder);
    assert!(check_kanban_verdict_allowed(&task, coder, coder_session).is_err());
    assert!(check_kanban_verdict_allowed(&task, coder, review_session).is_ok());
    task.status = KanbanStatus::Running;
    assert!(check_kanban_verdict_allowed(&task, coder, review_session).is_err());
    // Tainted reviewers may still record verdicts (an approval waits for the operator).
    assert!(untrusted_tool_allowed("kanban_review_verdict"));
    assert!(!untrusted_tool_allowed("kanban_complete"));
}

#[tokio::test]
async fn goal_achieved_without_reviewer_honors_ci_contract() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
    let ws = tmp.path().join("coder");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "coder".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let task = store
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: None,
            title: "ship it".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(bot.id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: true,
            quality_gate_cmd: Some("true".to_owned()),
            quality_gate_from_agent: false,
        })
        .unwrap();
    mgr.set_kanban_runtime_state(
        task.id,
        KanbanStatus::Running,
        Some(main.id),
        None,
        &[],
        0,
        None,
    )
    .unwrap();
    mgr.set_kanban_contract(task.id, Some("acme/app")).unwrap();
    mgr.attach_goal_record(
        main.id,
        "ship it".to_owned(),
        hespa_proto::GoalContract::default(),
        Vec::new(),
        vec!["true".to_owned()],
        5,
        false,
    )
    .unwrap();

    // Gates pass, but there is no PR/branch to satisfy the CI contract: never Done.
    mgr.complete_goal_from_mcp(main.id, "done").await.unwrap();
    let (after, _) = mgr.get_kanban_task_detail(task.id).unwrap();
    assert_eq!(after.status, KanbanStatus::Blocked);
    assert!(after.last_error.unwrap_or_default().contains("acme/app"));
}

#[tokio::test]
async fn kanban_create_batch_plans_a_dag_and_is_denied_for_tainted_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
    let (architect, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "architect".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
            persona: "Test".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })
        .unwrap();
    let ctx = McpSessionContext {
        bot_id: architect.id,
        session_id: main.id,
    };
    mgr.begin_kanban_plan("auth", main.id).unwrap();
    let args = json!({
        "board": "auth",
        "tasks": [
            { "key": "ui", "title": "Login UI", "depends_on": ["api"] },
            { "key": "api", "title": "OAuth API", "bot_name": "architect" }
        ]
    });
    let out = execute_tool(&mgr, &ctx, "kanban_create_batch", &args)
        .await
        .unwrap();
    assert!(out.contains("Created 2 Kanban tasks"), "{out}");
    assert!(out.contains("wait as a plan"), "{out}");
    let tasks = mgr.store.list_kanban_tasks(Some("auth")).unwrap();
    assert_eq!(tasks.len(), 2);
    assert!(tasks.iter().all(|t| t.status == KanbanStatus::Planned));
    let ui = tasks.iter().find(|t| t.title == "Login UI").unwrap();
    let api = tasks.iter().find(|t| t.title == "OAuth API").unwrap();
    assert_eq!(ui.parent_ids, vec![api.id]);
    assert_eq!(api.assignee_bot_id, Some(architect.id));

    // Unknown bots and cycles create nothing.
    let bad_bot =
        json!({ "board": "auth", "tasks": [{ "key": "x", "title": "X", "bot_name": "ghost" }] });
    assert!(
        execute_tool(&mgr, &ctx, "kanban_create_batch", &bad_bot)
            .await
            .is_err()
    );
    let cycle = json!({ "board": "auth", "tasks": [
            { "key": "a", "title": "A", "depends_on": ["b"] },
            { "key": "b", "title": "B", "depends_on": ["a"] }
        ] });
    assert!(
        execute_tool(&mgr, &ctx, "kanban_create_batch", &cycle)
            .await
            .is_err()
    );
    assert_eq!(mgr.store.list_kanban_tasks(Some("auth")).unwrap().len(), 2);

    // Tainted sessions can never plan work.
    assert!(!untrusted_tool_allowed("kanban_create_batch"));
    mgr.mark_session_untrusted(main.id).await;
    let err = execute_tool(&mgr, &ctx, "kanban_create_batch", &args)
        .await
        .unwrap_err();
    assert!(err.contains("Blocked"), "{err}");
}

#[tokio::test]
async fn cross_bot_reads_are_operator_opt_in_and_never_for_tainted_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
    let mk = |name: &str| CreateBotSpec {
        acp: None,
        name: name.to_owned(),
        engine: EngineKind::ClaudeCode,
        workspace_path: tmp.path().join(name).to_string_lossy().into_owned(),
        persona: "Test".to_owned(),
        model: None,
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions: PermissionMode::Manual,
    };
    let (alpha, alpha_main) = mgr.create_bot(&mk("alpha")).unwrap();
    let (beta, beta_main) = mgr.create_bot(&mk("beta")).unwrap();
    for (bot, session, text) in [
        (&alpha, &alpha_main, "zebrafish alpha own note"),
        (&beta, &beta_main, "zebrafish beta private note"),
    ] {
        store
            .append_event(
                session.id,
                bot.id,
                EventPayload::UserMessage {
                    steered: false,
                    delivery_id: Uuid::new_v4(),
                    text: text.to_owned(),
                    attachments: Vec::new(),
                    origin: None,
                },
            )
            .unwrap();
    }

    let ctx = McpSessionContext {
        bot_id: alpha.id,
        session_id: alpha_main.id,
    };
    let args = json!({ "query": "zebrafish", "all_bots": true });
    let all = json!({ "all_bots": true });
    let beta_ctx = McpSessionContext {
        bot_id: beta.id,
        session_id: beta_main.id,
    };
    execute_tool(
        &mgr,
        &beta_ctx,
        "schedule_create",
        &json!({ "name": "beta-secret-job", "kind": "every", "spec": "3600", "prompt": "x" }),
    )
    .await
    .unwrap();

    // Default: all_bots is ignored, only alpha's own history is returned.
    assert!(!mgr.allow_cross_bot_history());
    let out = execute_tool(&mgr, &ctx, "history_search", &args)
        .await
        .unwrap();
    assert!(out.contains("alpha own note"), "{out}");
    assert!(!out.contains("beta private note"), "{out}");
    assert!(out.contains("cross-bot access is disabled"), "{out}");
    let jobs = execute_tool(&mgr, &ctx, "schedule_list", &all)
        .await
        .unwrap();
    assert!(!jobs.contains("beta-secret-job"), "{jobs}");
    assert!(jobs.contains("cross-bot access is disabled"), "{jobs}");
    let evo = execute_tool(&mgr, &ctx, "evolution_status", &all)
        .await
        .unwrap();
    assert!(evo.contains("cross-bot access is disabled"), "{evo}");

    // Operator opt-in: trusted sessions may search across bots.
    mgr.set_allow_cross_bot_history(true);
    let out = execute_tool(&mgr, &ctx, "history_search", &args)
        .await
        .unwrap();
    assert!(out.contains("beta private note"), "{out}");
    let jobs = execute_tool(&mgr, &ctx, "schedule_list", &all)
        .await
        .unwrap();
    assert!(jobs.contains("beta-secret-job"), "{jobs}");
    let evo = execute_tool(&mgr, &ctx, "evolution_status", &all)
        .await
        .unwrap();
    assert!(!evo.contains("cross-bot access is disabled"), "{evo}");

    // Tainted sessions stay restricted to their own bot even with the opt-in.
    mgr.mark_session_untrusted(alpha_main.id).await;
    let out = execute_tool(&mgr, &ctx, "history_search", &args)
        .await
        .unwrap();
    assert!(out.contains("alpha own note"), "{out}");
    assert!(!out.contains("beta private note"), "{out}");
    let jobs = execute_tool(&mgr, &ctx, "schedule_list", &all)
        .await
        .unwrap();
    assert!(!jobs.contains("beta-secret-job"), "{jobs}");
    let evo = execute_tool(&mgr, &ctx, "evolution_status", &all)
        .await
        .unwrap();
    assert!(evo.contains("cross-bot access is disabled"), "{evo}");
}

#[test]
fn stale_session_mcp_configs_are_removed_except_live_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let run = tmp.path().join("run");
    let write = |sid: Uuid| {
        write_session_mcp_config(&run, sid, Uuid::new_v4(), "http://127.0.0.1:1/mcp", "t").unwrap()
    };
    let live = write(Uuid::new_v4());
    let stale_a = write(Uuid::new_v4());
    let stale_b = write(Uuid::new_v4());
    let sidecar = run.join(format!("native-session-{}.txt", Uuid::new_v4()));
    std::fs::write(&sidecar, "thread").unwrap();
    std::fs::create_dir(run.join("mcp-dir.json")).unwrap();

    let removed = remove_stale_session_mcp_configs(&run, &std::iter::once(live.clone()).collect());
    assert_eq!(removed, 2);
    assert!(live.is_file());
    assert!(!stale_a.exists() && !stale_b.exists());
    // Native session ids and anything that is not a session MCP config stay.
    assert!(sidecar.is_file());
    assert!(run.join("mcp-dir.json").is_dir());
    // A missing directory is not an error.
    assert_eq!(
        remove_stale_session_mcp_configs(&tmp.path().join("missing"), &Default::default()),
        0
    );
}

#[tokio::test]
async fn daemon_startup_sweeps_stale_session_mcp_configs() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let leftover = write_session_mcp_config(
        &store.runtime_dir(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        "http://127.0.0.1:1/mcp",
        "old-token",
    )
    .unwrap();
    let mgr = SessionManager::new_awaiting_startup(
        Arc::clone(&store),
        Arc::new(ReplayEngineFactory::builtin_fixture()),
        None,
        "test-host".to_owned(),
    );
    assert!(leftover.is_file());
    mgr.complete_startup();
    assert!(!leftover.exists());
}

#[cfg(unix)]
#[test]
fn session_mcp_config_is_owner_only_from_creation() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let run = tmp.path().join("run");
    let session_id = Uuid::new_v4();
    let process_token = Uuid::new_v4();
    // A stale world-readable file must be replaced, not written into.
    std::fs::create_dir_all(&run).unwrap();
    let stale = run.join(format!("mcp-{session_id}-{process_token}.json"));
    std::fs::write(&stale, "{}").unwrap();
    std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644)).unwrap();

    let path = write_session_mcp_config(
        &run,
        session_id,
        process_token,
        "http://127.0.0.1:1/mcp",
        "hsp_secret",
    )
    .unwrap();
    assert_eq!(path, stale);
    let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    let dir_mode = std::fs::metadata(&run).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600);
    assert_eq!(dir_mode, 0o700);
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("Bearer hsp_secret")
    );
}

/// Current Claude Code probes `server/discover` before `initialize`: the loopback server
/// (a 2025-03-26 revision) answers with JSON-RPC -32601 for the request id, so the client
/// falls back to the `initialize` handshake.
#[tokio::test]
async fn server_discover_probe_gets_method_not_found_and_initialize_still_works() {
    assert!(is_version_probe("server/discover"));
    assert!(!is_version_probe("tools/list"));
    assert!(!is_version_probe("server/unknown"));

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(store, engine, None, "test".to_owned());
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "probe".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
    let app = build_router(Arc::clone(&mgr));
    let post = |body: Value| {
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let json_of = |resp: axum::response::Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };

    let resp = app
        .clone()
        .oneshot(post(json!({
            "jsonrpc": "2.0",
            "id": "server-discover-probe-1",
            "method": "server/discover",
            "params": {}
        })))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let val = json_of(resp).await;
    assert_eq!(val["jsonrpc"], "2.0");
    assert_eq!(
        val["id"], "server-discover-probe-1",
        "the probe id is echoed"
    );
    assert_eq!(val["error"]["code"], -32601);
    assert!(val.get("result").is_none());

    let resp = app
        .oneshot(post(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "capabilities": {} }
        })))
        .await
        .unwrap();
    let val = json_of(resp).await;
    assert_eq!(val["id"], 1);
    assert_eq!(val["result"]["protocolVersion"], "2025-03-26");
}

async fn tools_list_for(mgr: &Arc<SessionManager>, bot: Uuid, session: Uuid) -> Vec<Value> {
    let token = mgr.mcp_registry().issue_token(bot, session).await;
    let resp = build_router(Arc::clone(mgr))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let val: Value = serde_json::from_slice(&bytes).unwrap();
    val["result"]["tools"].as_array().unwrap().clone()
}

#[tokio::test]
async fn tools_list_marks_core_tools_always_load_for_antigravity_bots_only() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(store, engine, None, "test".to_owned());
    let spec = |name: &str, engine: EngineKind| CreateBotSpec {
        acp: None,
        name: name.to_owned(),
        engine,
        workspace_path: tmp.path().join(name).to_string_lossy().into_owned(),
        persona: "Test".to_owned(),
        model: None,
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions: PermissionMode::BypassPermissions,
    };
    let baseline = definitions::tool_definitions();
    let names: Vec<&str> = baseline
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for eager in definitions::ANTIGRAVITY_EAGER_TOOLS {
        assert!(names.contains(eager), "{eager} is not a Hespa tool");
    }

    // Claude Code, Codex and Gemini get the definitions byte for byte.
    for (name, kind) in [
        ("claude", EngineKind::ClaudeCode),
        ("codex", EngineKind::Codex),
        ("gemini", EngineKind::Gemini),
    ] {
        let (bot, main) = mgr.create_bot(&spec(name, kind)).unwrap();
        let tools = tools_list_for(&mgr, bot.id, main.id).await;
        assert_eq!(Value::Array(tools), baseline, "{name}");
    }

    let (bot, main) = mgr
        .create_bot(&spec("agy", EngineKind::Antigravity))
        .unwrap();
    let mut tools = tools_list_for(&mgr, bot.id, main.id).await;
    let mut eager = Vec::new();
    for tool in &mut tools {
        if let Some(meta) = tool.as_object_mut().unwrap().remove("_meta") {
            assert_eq!(meta, json!({"antigravity/alwaysLoad": true}));
            eager.push(tool["name"].as_str().unwrap().to_owned());
        }
    }
    let mut expected: Vec<String> = definitions::ANTIGRAVITY_EAGER_TOOLS
        .iter()
        .map(|t| (*t).to_owned())
        .collect();
    expected.sort();
    eager.sort();
    assert_eq!(eager, expected);
    // Apart from the marker, nothing differs.
    assert_eq!(Value::Array(tools), baseline);
}

#[tokio::test]
async fn mcp_channel_send_reports_delivery_and_is_gated_for_tainted_sessions() {
    use crate::manager::{DaemonBroadcast, TaintSource, ToolTrustOptIns};
    use hespa_proto::ChannelKind;
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
    let ws = tmp.path().join("sender");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "sender".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Sender".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    std::fs::write(ws.join("report.pdf"), b"%PDF").unwrap();
    let ctx = McpSessionContext {
        bot_id: bot.id,
        session_id: main.id,
    };

    // No bridge running: nothing is broadcast, the agent learns why.
    let err = execute_tool(
        &mgr,
        &ctx,
        "channel_send",
        &json!({ "target": "telegram:42", "text": "hi" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("not running"), "{err}");
    let err = execute_tool(
        &mgr,
        &ctx,
        "channel_send",
        &json!({ "target": "inbox", "text": "hi" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("channel target"), "{err}");

    // A fake Telegram bridge: allows chat 42 only and confirms like the real ones.
    mgr.channel_bridge_connection(ChannelKind::Telegram, true);
    let mut rx = mgr.subscribe();
    let bridge_mgr = Arc::clone(&mgr);
    let bridge = tokio::spawn(async move {
        let mut seen = Vec::new();
        while let Ok(msg) = rx.recv().await {
            if let DaemonBroadcast::ChannelDelivery(d) = msg {
                let (chats, error) = match d.chat.as_deref() {
                    Some("42") => (vec!["42".to_owned()], None),
                    Some(other) => (Vec::new(), Some(format!("chat `{other}` is not allowed"))),
                    None => (vec!["42".to_owned()], None),
                };
                seen.push((d.text.clone(), d.files.len(), d.bot_id));
                bridge_mgr.channel_delivery_result(d.id, chats, error);
                if seen.len() == 3 {
                    return seen;
                }
            }
        }
        seen
    });

    let out = execute_tool(
        &mgr,
        &ctx,
        "channel_send",
        &json!({ "target": "telegram:42", "text": "The report", "file": "report.pdf" }),
    )
    .await
    .unwrap();
    assert_eq!(out, "Sent to telegram:42 (1 file).");
    let err = execute_tool(
        &mgr,
        &ctx,
        "channel_send",
        &json!({ "target": "telegram:999", "text": "hi" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("not allowed"), "{err}");
    // Files outside the workspace are refused before anything is sent.
    let err = execute_tool(
        &mgr,
        &ctx,
        "channel_send",
        &json!({ "target": "telegram", "text": "x", "file": "../../etc/hosts" }),
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("outside") || err.contains("cannot open"),
        "{err}"
    );

    // Tainted by a source without tool trust: blocked like other privileged tools.
    mgr.mark_session_untrusted(main.id).await;
    let err = execute_tool(
        &mgr,
        &ctx,
        "channel_send",
        &json!({ "target": "telegram", "text": "exfiltrate" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("Blocked"), "{err}");
    mgr.clear_session_untrusted(main.id).await;

    // Tainted by a source the operator trusts with tools (`[email] trust_tools`): allowed.
    mgr.set_source_tool_trust(ToolTrustOptIns {
        email: true,
        ..ToolTrustOptIns::default()
    });
    mgr.taint_session(main.id, TaintSource::Channel).await;
    let out = execute_tool(
        &mgr,
        &ctx,
        "channel_send",
        &json!({ "target": "telegram", "text": "summary" }),
    )
    .await
    .unwrap();
    assert_eq!(out, "Sent to telegram:42.");

    let seen = bridge.await.unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0], ("The report".to_owned(), 1, bot.id));
    let audit = mgr
        .list_audit(Some(bot.id), Some("channel_send"), 10)
        .unwrap();
    assert!(audit.len() >= 3, "{audit:?}");
}
