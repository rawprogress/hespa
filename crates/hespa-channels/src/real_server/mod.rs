//! Opt-in integration tests against real servers in containers (`make it-channels`).
//!
//! Every test here is `#[ignore]`d, so `cargo test` and `make check` never run it. With
//! `--ignored` each test starts its server image with the first working container runtime:
//! `HESPA_IT_RUNTIME` if set, else `podman`, else `docker` on `PATH`. Without a runtime the
//! tests print a note and pass, unless `HESPA_IT_REQUIRED=1` (CI) turns that into a failure.
//!
//! Images are pinned and can be overridden (`HESPA_IT_MATRIX_IMAGE`, `HESPA_IT_MAIL_IMAGE`).
//! Ports are published on `127.0.0.1` only, containers are removed when a test ends.

mod email;
mod matrix;
mod signal;

use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

/// Upper bound for one wait on a real server (startup, sync round trips, IDLE pushes).
pub(super) const REAL_WAIT: Duration = Duration::from_secs(60);

/// A container runtime CLI (`podman` or `docker`).
#[derive(Debug, Clone)]
pub(super) struct Runtime {
    program: String,
}

impl Runtime {
    /// The configured or first working runtime; `None` (test skipped) when there is none.
    ///
    /// # Panics
    /// With `HESPA_IT_REQUIRED=1` when no runtime works.
    pub(super) async fn detect(test: &str) -> Option<Self> {
        let candidates: Vec<String> = match std::env::var("HESPA_IT_RUNTIME") {
            Ok(rt) if !rt.trim().is_empty() => vec![rt.trim().to_owned()],
            _ => vec!["podman".to_owned(), "docker".to_owned()],
        };
        for program in candidates {
            let ok = Command::new(&program)
                .arg("info")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await
                .is_ok_and(|s| s.success());
            if ok {
                return Some(Self { program });
            }
        }
        let required = std::env::var("HESPA_IT_REQUIRED").is_ok_and(|v| v == "1");
        assert!(
            !required,
            "{test}: HESPA_IT_REQUIRED=1 but no working container runtime (podman or docker)"
        );
        eprintln!("{test}: skipped, no working container runtime (podman or docker) found");
        None
    }

    /// The runtime's executable (`podman` or `docker`).
    pub(super) fn program(&self) -> &str {
        &self.program
    }

    /// Removes every container labeled `hespa-it=<run>` (started outside [`Self::start`]).
    pub(super) async fn remove_labeled(&self, run: &str) {
        let out = Command::new(&self.program)
            .args(["ps", "-aq", "--filter", &format!("label=hespa-it={run}")])
            .output()
            .await;
        let Ok(out) = out else { return };
        for id in String::from_utf8_lossy(&out.stdout).split_whitespace() {
            let _ = Command::new(&self.program)
                .args(["rm", "-f", id])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
    }

    /// Starts `image` detached with `ports` published on random loopback ports.
    pub(super) async fn start(
        &self,
        image: &str,
        ports: &[u16],
        env: &[(&str, &str)],
        args: &[&str],
    ) -> Container {
        let name = format!("hespa-it-{}", uuid::Uuid::new_v4().simple());
        let mut cmd = Command::new(&self.program);
        cmd.args(["run", "-d", "--rm", "--name", &name]);
        for port in ports {
            cmd.args(["-p", &format!("127.0.0.1::{port}")]);
        }
        for (key, value) in env {
            cmd.args(["-e", &format!("{key}={value}")]);
        }
        cmd.arg(image).args(args);
        let out = cmd
            .output()
            .await
            .unwrap_or_else(|e| panic!("{} run {image}: {e}", self.program));
        assert!(
            out.status.success(),
            "{} run {image} failed: {}",
            self.program,
            String::from_utf8_lossy(&out.stderr)
        );
        let mut mapped = Vec::new();
        for port in ports {
            let out = Command::new(&self.program)
                .args(["port", &name, &format!("{port}/tcp")])
                .output()
                .await
                .unwrap_or_else(|e| panic!("{} port: {e}", self.program));
            let text = String::from_utf8_lossy(&out.stdout);
            let host_port = text
                .lines()
                .filter_map(|l| l.trim().rsplit(':').next()?.parse::<u16>().ok())
                .next()
                .unwrap_or_else(|| panic!("no published port for {port}: {text}"));
            mapped.push((*port, host_port));
        }
        Container {
            runtime: self.program.clone(),
            name,
            ports: mapped,
        }
    }
}

/// A running container; removed (`rm -f`) on drop.
#[derive(Debug)]
pub(super) struct Container {
    runtime: String,
    name: String,
    ports: Vec<(u16, u16)>,
}

impl Container {
    /// Loopback port published for the container's `port`.
    pub(super) fn port(&self, port: u16) -> u16 {
        self.ports
            .iter()
            .find(|(inner, _)| *inner == port)
            .map(|(_, host)| *host)
            .unwrap_or_else(|| panic!("port {port} was not published"))
    }

    /// The container's log (for failure messages).
    pub(super) async fn logs(&self) -> String {
        Command::new(&self.runtime)
            .args(["logs", "--tail", "40", &self.name])
            .output()
            .await
            .map(|o| {
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                )
            })
            .unwrap_or_default()
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = std::process::Command::new(&self.runtime)
            .args(["rm", "-f", &self.name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// `HESPA_IT_<key>` or the pinned default image.
pub(super) fn image(key: &str, default: &str) -> String {
    std::env::var(format!("HESPA_IT_{key}"))
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

/// Polls `probe` until it returns `Some` or [`REAL_WAIT`] passes.
pub(super) async fn eventually<T, F, Fut>(what: &str, mut probe: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = tokio::time::Instant::now() + REAL_WAIT;
    loop {
        if let Some(v) = probe().await {
            return v;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
