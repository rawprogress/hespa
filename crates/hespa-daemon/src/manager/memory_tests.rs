//! Memory maintenance through the manager: permanent deletion with audit redaction,
//! the `memory_review` routine, export, and opt-in embeddings against a fake
//! OpenAI-compatible endpoint.

use hespa_proto::{
    CreateJobSpec, EpistemicState, JobAction, JobDelivery, JobKind, JobRunOutcome, JobTarget,
    MemoryConfig, MemoryEmbeddingsConfig, MemoryExportFormat, QuotaPolicy, RememberFactSpec,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::race_tests::{ManualFactory, bot_spec};
use super::*;

struct Rig {
    _tmp: tempfile::TempDir,
    mgr: Arc<SessionManager>,
    bot_id: Uuid,
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("ws")).unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let mgr = SessionManager::new(
        store,
        Arc::new(ManualFactory::default()),
        None,
        "test-host".to_owned(),
    );
    let (bot, _) = mgr.create_bot(&bot_spec(&tmp)).unwrap();
    Rig {
        _tmp: tmp,
        mgr,
        bot_id: bot.id,
    }
}

fn fact(subject: &str, predicate: &str, object: &str) -> RememberFactSpec {
    RememberFactSpec {
        bot_id: None,
        subject: subject.to_owned(),
        predicate: predicate.to_owned(),
        object: object.to_owned(),
        valid_from: None,
        source_session_id: None,
        source_seq: None,
        epistemic: EpistemicState::Confirmed,
        base_salience: None,
    }
}

#[tokio::test]
async fn hard_forget_needs_confirmation_and_redacts_audit_mentions() {
    let r = rig();
    let mut rx = r.mgr.tx.subscribe();
    let old = r
        .mgr
        .remember_memory(&fact("alice", "editor", "vim"))
        .unwrap();
    let new = r
        .mgr
        .remember_memory(&fact("alice", "editor", "kakoune"))
        .unwrap();
    r.mgr.invalidate_memory(new.fact.id, Some("typo")).unwrap();
    let keep = r
        .mgr
        .remember_memory(&fact("bob", "editor", "emacs"))
        .unwrap();

    assert!(r.mgr.forget_memory_hard(old.fact.id, false).is_err());
    assert!(r.mgr.get_memory_fact(old.fact.id).is_ok());

    let deleted = r.mgr.forget_memory_hard(old.fact.id, true).unwrap();
    assert_eq!(deleted.len(), 2);
    assert!(r.mgr.get_memory_fact(new.fact.id).is_err());
    assert!(r.mgr.get_memory_fact(keep.fact.id).is_ok());

    let audit = r.mgr.list_audit(None, None, 100).unwrap();
    let text: Vec<&str> = audit.iter().map(|a| a.summary.as_str()).collect();
    assert!(
        !text
            .iter()
            .any(|s| s.contains("vim") || s.contains("kakoune")),
        "{text:#?}"
    );
    assert!(text.iter().any(|s| s.contains("emacs")));
    assert!(
        audit
            .iter()
            .any(|a| a.kind == "memory_forget" && a.summary.contains("2 fact(s)"))
    );

    let mut forgotten = None;
    while let Ok(msg) = rx.try_recv() {
        if let DaemonBroadcast::MemoryForgotten(ids) = msg {
            forgotten = Some(ids);
        }
    }
    assert_eq!(forgotten, Some(deleted));
}

#[tokio::test]
async fn memory_review_routine_posts_a_digest_only_when_needed() {
    let r = rig();
    let spec = CreateJobSpec {
        bot_id: r.bot_id,
        name: "weekly-memory-review".to_owned(),
        kind: JobKind::Cron,
        spec: "0 9 * * 1".to_owned(),
        prompt: String::new(),
        target: JobTarget::Thread,
        active_hours: None,
        idle_only: false,
        pre_check_cmd: None,
        quota_policy: QuotaPolicy::Run,
        action: JobAction::MemoryReview,
        delivery: JobDelivery::InboxOnOutput,
        use_local_tz: false,
        timezone: None,
        deliver_to: Vec::new(),
    };
    let job = r.mgr.create_job(&spec).unwrap();
    r.mgr
        .remember_memory(&fact("user", "likes", "tea"))
        .unwrap();

    let quiet = r.mgr.run_job_now(job.id).await.unwrap();
    assert_eq!(quiet.outcome, JobRunOutcome::NothingToDo);
    assert!(r.mgr.list_postfach(false).unwrap().is_empty());

    r.mgr
        .remember_memory(&fact("user", "dislikes", "tea"))
        .unwrap();
    let run = r.mgr.run_job_now(job.id).await.unwrap();
    assert_eq!(run.outcome, JobRunOutcome::Succeeded);
    assert!(run.summary.contains("1 contradicting"), "{}", run.summary);
    assert!(run.summary.contains("user likes tea"));
    let inbox = r.mgr.list_postfach(false).unwrap();
    assert_eq!(
        inbox.len(),
        1,
        "the digest lands in the Inbox (and Needs-You)"
    );
}

#[tokio::test]
async fn export_names_bots_and_covers_every_fact() {
    let r = rig();
    let mut scoped = fact("user", "prefers_editor", "helix");
    scoped.bot_id = Some(r.bot_id);
    r.mgr.remember_memory(&scoped).unwrap();
    r.mgr.remember_memory(&fact("api", "port", "8080")).unwrap();
    let md = r
        .mgr
        .export_memory(None, true, MemoryExportFormat::Markdown)
        .unwrap();
    assert_eq!(md.fact_count, 2);
    let bot_name = r.mgr.get_bot(r.bot_id).unwrap().name;
    assert!(
        md.content.contains(&format!("bot {bot_name}")),
        "{}",
        md.content
    );
    let scoped_only = r
        .mgr
        .export_memory(Some(r.bot_id), false, MemoryExportFormat::Json)
        .unwrap();
    assert_eq!(scoped_only.fact_count, 2, "bot scope includes global facts");
}

/// Minimal OpenAI-compatible `/v1/embeddings` server: texts mentioning cars map to
/// `[1, 0]`, everything else to `[0, 1]`. Returns the base URL and the request count.
async fn fake_embeddings_server() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut buf = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                let n = sock.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let len = text[..head_end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if buf.len() >= head_end + 4 + len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&buf).to_string();
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("{}");
            let req: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let inputs = req["input"].as_array().cloned().unwrap_or_default();
            let data: Vec<serde_json::Value> = inputs
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let s = v.as_str().unwrap_or_default().to_lowercase();
                    let vec = if s.contains("tesla") || s.contains("vehicle") {
                        [1.0, 0.0]
                    } else {
                        [0.0, 1.0]
                    };
                    serde_json::json!({ "index": i, "embedding": vec })
                })
                .collect();
            let payload = serde_json::json!({ "data": data }).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    (format!("http://{addr}/v1"), hits)
}

#[tokio::test]
async fn embeddings_are_opt_in_backfilled_and_blend_into_recall() {
    let r = rig();
    let car = r
        .mgr
        .remember_memory(&fact("user", "drives", "Tesla Model 3"))
        .unwrap();
    r.mgr
        .remember_memory(&fact("user", "owns", "a golden retriever"))
        .unwrap();

    // Off by default: no requests, lexical recall only.
    assert_eq!(r.mgr.backfill_embeddings_once().await, Ok(0));
    let stats = r.mgr.memory_stats().unwrap();
    assert_eq!(stats.embeddings.map(|e| e.enabled), Some(false));
    assert!(
        r.mgr
            .recall_memory_hybrid("which vehicle", None, None, 5)
            .await
            .unwrap()
            .is_empty()
    );

    let (base_url, hits) = fake_embeddings_server().await;
    r.mgr.set_memory_config(
        MemoryConfig {
            embeddings: MemoryEmbeddingsConfig {
                enabled: true,
                base_url,
                model: "toy-embed".to_owned(),
                ..MemoryEmbeddingsConfig::default()
            },
            ..MemoryConfig::default()
        },
        None,
    );
    assert_eq!(r.mgr.backfill_embeddings_once().await, Ok(2));
    assert_eq!(r.mgr.backfill_embeddings_once().await, Ok(0));
    let status = r.mgr.memory_stats().unwrap().embeddings.unwrap();
    assert!(status.enabled);
    assert_eq!((status.embedded_facts, status.pending_facts), (2, 0));

    let hits_before = hits.load(Ordering::SeqCst);
    let recalled = r
        .mgr
        .recall_memory_hybrid("which vehicle", None, None, 5)
        .await
        .unwrap();
    assert_eq!(recalled[0].fact.id, car.fact.id);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        hits_before + 1,
        "one query embedding"
    );

    // An unreachable endpoint degrades to lexical recall and reports the error.
    r.mgr.set_memory_config(
        MemoryConfig {
            embeddings: MemoryEmbeddingsConfig {
                enabled: true,
                base_url: "http://127.0.0.1:9/v1".to_owned(),
                model: "toy-embed".to_owned(),
                timeout_secs: 1,
                ..MemoryEmbeddingsConfig::default()
            },
            ..MemoryConfig::default()
        },
        None,
    );
    let lexical = r
        .mgr
        .recall_memory_hybrid("Tesla", None, None, 5)
        .await
        .unwrap();
    assert_eq!(lexical[0].fact.id, car.fact.id);
    let status = r.mgr.memory_stats().unwrap().embeddings.unwrap();
    assert!(status.last_error.is_some());
}
