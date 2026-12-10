//! Signal bridge against a real `signal-cli` (official image).
//!
//! Signal has no test server: registering an account needs a real phone number and a
//! captcha, so messages cannot be exchanged here. What runs against the real program is
//! everything up to that point, in both transports: the JSON-RPC envelope (`version`,
//! `listAccounts`), the HTTP event stream endpoint, and how an unregistered account is
//! reported (a clean `failed` status instead of a restart loop).

use std::ffi::OsString;
use std::time::Duration;

use hespa_proto::{ChannelKind, ChannelState, ClientFrame, SignalConfig};
use tempfile::TempDir;
use tokio::sync::watch;

use super::{REAL_WAIT, Runtime, image};
use crate::chat_core::testkit::FakeDaemon;
use crate::signal::Timing;
use crate::{BridgeOptions, ChannelError};

/// amd64 only; runs emulated on arm64 hosts.
const IMAGE: &str = "ghcr.io/asamk/signal-cli:0.14.11";
const PORT: u16 = 8080;
const ACCOUNT: &str = "+15550001111";

fn config(http_url: Option<String>) -> SignalConfig {
    SignalConfig {
        account: ACCOUNT.to_owned(),
        cli_path: None,
        http_url,
        allowed_chat_ids: vec!["+15550002222".to_owned()],
        allowed_user_ids: Vec::new(),
        default_bot: "coder".to_owned(),
        push_postfach: false,
    }
}

/// Runs the bridge until it stops and returns its result plus the `failed` detail.
async fn run_until_failed(
    config: SignalConfig,
    path_env: Option<OsString>,
) -> (String, ChannelError) {
    let (mut daemon, _bot, _main) = FakeDaemon::start("coder").await;
    daemon.wait = REAL_WAIT * 2;
    let tmp = TempDir::new().unwrap();
    let options = BridgeOptions {
        ws_url: daemon.url.clone(),
        data_dir: tmp.path().to_path_buf(),
        routes: Vec::new(),
        collect_debounce_ms: 0,
        voice: None,
    };
    let (_tx, rx) = watch::channel(false);
    let task = tokio::spawn(crate::signal::run_with(
        options,
        config,
        rx,
        path_env,
        Timing::default(),
    ));
    let frame = daemon
        .expect("signal failed status", |f| {
            matches!(f, ClientFrame::ReportChannelStatus { report }
                if report.channel == ChannelKind::Signal && report.state == ChannelState::Failed)
        })
        .await;
    let ClientFrame::ReportChannelStatus { report } = frame else {
        unreachable!()
    };
    let result = tokio::time::timeout(Duration::from_secs(20), task)
        .await
        .expect("the bridge stops after reporting failed")
        .unwrap();
    let Err(err) = result else {
        panic!("expected an error, got {result:?}");
    };
    (report.detail.unwrap_or_default(), err)
}

#[tokio::test]
#[ignore = "real signal-cli in a container: run `make it-channels`"]
async fn it_signal_cli_http_daemon_reports_an_unregistered_account() {
    let Some(runtime) = Runtime::detect("it_signal_http").await else {
        return;
    };
    let server = runtime
        .start(
            &image("SIGNAL_IMAGE", IMAGE),
            &[PORT],
            &[],
            &["daemon", "--http", "0.0.0.0:8080"],
        )
        .await;
    let base = format!("http://127.0.0.1:{}", server.port(PORT));
    let http = reqwest::Client::new();
    let ready = tokio::time::timeout(REAL_WAIT * 2, async {
        loop {
            if http
                .get(format!("{base}/api/v1/check"))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await;
    assert!(
        ready.is_ok(),
        "signal-cli did not start:\n{}",
        server.logs().await
    );

    // A daemon without accounts lists `[]` and refuses the account's event stream (400).
    let (detail, err) = run_until_failed(config(Some(base.clone())), None).await;
    assert!(detail.contains("not registered"), "{detail}");
    assert!(matches!(err, ChannelError::Config(_)), "{err:?}");
}

#[tokio::test]
#[ignore = "real signal-cli in a container: run `make it-channels`"]
async fn it_signal_cli_stdio_reports_an_unregistered_account() {
    let Some(runtime) = Runtime::detect("it_signal_stdio").await else {
        return;
    };
    // `signal-cli` on PATH is a wrapper that runs the image with stdin attached, so the
    // bridge spawns the real program (`signal-cli -a <account> jsonRpc`).
    let run = uuid::Uuid::new_v4().simple().to_string();
    let bin = TempDir::new().unwrap();
    let wrapper = bin.path().join("signal-cli");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec {} run -i --rm --label hespa-it={run} {} \"$@\"\n",
            runtime.program(),
            image("SIGNAL_IMAGE", IMAGE)
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut path = OsString::from(bin.path());
    if let Some(system) = std::env::var_os("PATH") {
        path.push(":");
        path.push(system);
    }
    let (detail, err) = run_until_failed(config(None), Some(path)).await;
    runtime.remove_labeled(&run).await;
    assert!(detail.contains("not registered"), "{detail}");
    assert!(matches!(err, ChannelError::Config(_)), "{err:?}");
}
