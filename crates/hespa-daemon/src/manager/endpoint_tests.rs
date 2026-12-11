//! OpenAI-compatible endpoint bots: stored keys, model listing through the manager, the
//! OpenCode profile written at launch, and cleanup on delete.

use hespa_proto::{AuthMode, PermissionMode, SandboxMode, SecretString, managed_key_env};

use super::race_tests::ManualFactory;
use super::*;

const MODELS: &str = r#"{"data":[
  {"id":"coder","model_spec":{"name":"Coder","availableContextTokens":131072,"capabilities":{"supportsFunctionCalling":true}}},
  {"id":"chat","model_spec":{"capabilities":{"supportsFunctionCalling":false}}}
]}"#;

/// One-shot fake `GET /models` server; yields the raw request it received.
async fn serve_once(body: &'static str) -> (String, tokio::task::JoinHandle<Option<String>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.ok()?;
        let mut buf = vec![0u8; 8192];
        let n = sock.read(&mut buf).await.ok()?;
        let req = String::from_utf8_lossy(&buf[..n]).into_owned();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(resp.as_bytes()).await.ok()?;
        Some(req)
    });
    (format!("http://{addr}/v1"), handle)
}

fn rig() -> (tempfile::TempDir, Arc<SessionManager>) {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("ws")).unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let mgr = SessionManager::new(
        store,
        Arc::new(ManualFactory::default()),
        None,
        "test-host".to_owned(),
    );
    (tmp, mgr)
}

fn endpoint_bot(mgr: &SessionManager, tmp: &tempfile::TempDir, base: &str) -> Bot {
    let spec = CreateBotSpec::openai_endpoint(
        "endpoint",
        tmp.path().join("ws").to_string_lossy(),
        base,
        "",
        Some("coder".to_owned()),
        PermissionMode::BypassPermissions,
    );
    mgr.create_bot(&spec).unwrap().0
}

#[tokio::test]
async fn stored_key_lists_models_writes_the_profile_and_is_removed_with_the_bot() {
    let (tmp, mgr) = rig();
    let (base, server) = serve_once(MODELS).await;
    let bot = endpoint_bot(&mgr, &tmp, &base);

    let updated = mgr
        .set_bot_api_key(bot.id, &SecretString::new("sk-endpoint-test"))
        .await
        .unwrap();
    let env = managed_key_env(bot.id);
    assert_eq!(
        updated.auth_mode,
        AuthMode::CustomEndpoint {
            base_url: base.clone(),
            api_key_env: env.clone(),
        }
    );
    let secrets = hespa_engine::secrets::secrets_env_path(tmp.path());
    let content = std::fs::read_to_string(&secrets).unwrap();
    assert!(content.contains(&format!("{env}=sk-endpoint-test")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&secrets).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    // The key never lands in the bot record.
    let stored = serde_json::to_string(&mgr.store.get_bot(bot.id).unwrap()).unwrap();
    assert!(!stored.contains("sk-endpoint-test"));

    let ServerFrame::EndpointModels {
        models,
        error,
        cached,
        ..
    } = mgr
        .list_endpoint_models(None, None, None, Some(bot.id), false)
        .await
        .unwrap()
    else {
        panic!("expected endpoint_models");
    };
    assert_eq!(error, None);
    assert!(!cached);
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["chat", "coder"]
    );
    assert!(models[0].lacks_tools());
    let req = server.await.unwrap().unwrap();
    assert!(
        req.to_ascii_lowercase()
            .contains("authorization: bearer sk-endpoint-test")
    );

    // Launch: the profile uses the cached list and references the key only by env name.
    let bot = mgr.store.get_bot(bot.id).unwrap();
    let launch_env = mgr.endpoint_launch_env(&bot).await.unwrap();
    let config_path = launch_env
        .iter()
        .find(|(k, _)| k == "OPENCODE_CONFIG")
        .map(|(_, v)| PathBuf::from(v))
        .unwrap();
    assert!(launch_env.iter().any(|(k, _)| k == "OPENCODE_DB"));
    assert!(
        launch_env
            .iter()
            .all(|(_, v)| !v.contains("sk-endpoint-test"))
    );
    let config = std::fs::read_to_string(&config_path).unwrap();
    assert!(!config.contains("sk-endpoint-test"));
    assert!(config.contains("{env:HESPA_ENDPOINT_API_KEY}"));
    assert!(config.contains("\"hespa/coder\""));
    assert!(config.contains("\"chat\""));

    mgr.delete_bot(bot.id).await.unwrap();
    assert!(!config_path.exists());
    let content = std::fs::read_to_string(&secrets).unwrap_or_default();
    assert!(!content.contains("sk-endpoint-test"));
}

#[tokio::test]
async fn removing_the_key_makes_the_bot_keyless() {
    let (tmp, mgr) = rig();
    let bot = endpoint_bot(&mgr, &tmp, "http://127.0.0.1:9/v1");
    mgr.set_bot_api_key(bot.id, &SecretString::new("sk-one"))
        .await
        .unwrap();
    let updated = mgr
        .set_bot_api_key(bot.id, &SecretString::new(""))
        .await
        .unwrap();
    assert!(matches!(
        updated.auth_mode,
        AuthMode::CustomEndpoint { ref api_key_env, .. } if api_key_env.is_empty()
    ));
    let secrets = hespa_engine::secrets::secrets_env_path(tmp.path());
    assert!(
        !std::fs::read_to_string(secrets)
            .unwrap_or_default()
            .contains("sk-one")
    );
}

#[tokio::test]
async fn subscription_bots_refuse_keys_and_missing_keys_fail_the_launch() {
    let (tmp, mgr) = rig();
    let (plain, _) = mgr.create_bot(&super::race_tests::bot_spec(&tmp)).unwrap();
    assert!(
        mgr.set_bot_api_key(plain.id, &SecretString::new("sk-x"))
            .await
            .is_err()
    );

    let spec = CreateBotSpec::openai_endpoint(
        "needs-key",
        tmp.path().join("ws").to_string_lossy(),
        "http://127.0.0.1:9/v1",
        "HESPA_TEST_UNSET_ENDPOINT_KEY",
        None,
        PermissionMode::BypassPermissions,
    );
    let (bot, _) = mgr.create_bot(&spec).unwrap();
    assert!(mgr.endpoint_launch_env(&bot).await.is_err());

    // The listing reports a missing key inline instead of failing the request.
    let ServerFrame::EndpointModels { error, .. } = mgr
        .list_endpoint_models(None, None, None, Some(bot.id), false)
        .await
        .unwrap()
    else {
        panic!("expected endpoint_models");
    };
    assert!(error.unwrap().contains("HESPA_TEST_UNSET_ENDPOINT_KEY"));

    // Endpoint bots do not run in the container sandbox yet.
    let keyless = endpoint_bot(&mgr, &tmp, "http://127.0.0.1:9/v1");
    mgr.set_bot_sandbox(keyless.id, SandboxMode::Docker, None, false)
        .await
        .unwrap();
    assert!(mgr.endpoint_launch_env(&keyless).await.is_err());
}
