//! OS background service installer for Hespa (macOS `launchd` LaunchAgent and
//! Linux `systemd --user` unit). Keeps the single-owner daemon alive 24/7.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use directories::BaseDirs;

const LAUNCHD_LABEL: &str = "dev.hespa.daemon";

pub fn install_service(bind: &str, data_dir: &Path) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("could not resolve current hespa executable path")?;
    let base = BaseDirs::new().context("could not resolve home directory")?;
    let home = base.home_dir();

    if cfg!(target_os = "macos") {
        let agents_dir = home.join("Library").join("LaunchAgents");
        fs::create_dir_all(&agents_dir)?;
        let plist_path = agents_dir.join(format!("{LAUNCHD_LABEL}.plist"));
        let log_path = data_dir.join("daemon.log");
        let path_env = std::env::var("PATH")
            .unwrap_or_else(|_| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".to_owned());

        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCHD_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>--data-dir</string>
        <string>{data_dir}</string>
        <string>daemon</string>
        <string>--bind</string>
        <string>{bind}</string>
        <string>run</string>
    </array>
    <key>EnvironmentVariables</key>
    <dict>
        <key>PATH</key>
        <string>{path_env}</string>
    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
            exe = xml_escape(&exe.to_string_lossy()),
            data_dir = xml_escape(&data_dir.to_string_lossy()),
            bind = xml_escape(bind),
            path_env = xml_escape(&path_env),
            log = xml_escape(&log_path.to_string_lossy()),
        );
        fs::write(&plist_path, plist)?;

        if let Some(domain) = macos_gui_domain() {
            let _ = Command::new("launchctl")
                .args(["bootout", &domain])
                .arg(&plist_path)
                .status();
            let bootstrap_ok = Command::new("launchctl")
                .args(["bootstrap", &domain])
                .arg(&plist_path)
                .status()
                .is_ok_and(|s| s.success());
            if bootstrap_ok {
                return Ok(plist_path);
            }
        }

        // Graceful fallback to legacy `launchctl load` when bootstrap is unavailable.
        let _ = Command::new("launchctl")
            .args(["unload", "-w"])
            .arg(&plist_path)
            .status();
        let status = Command::new("launchctl")
            .args(["load", "-w"])
            .arg(&plist_path)
            .status()
            .context("failed invoking launchctl")?;
        if !status.success() {
            bail!("launchctl bootstrap/load failed with status {status}");
        }
        Ok(plist_path)
    } else if cfg!(target_os = "linux") {
        let unit_dir = home.join(".config").join("systemd").join("user");
        fs::create_dir_all(&unit_dir)?;
        let unit_path = unit_dir.join("hespa.service");
        let path_env =
            std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_owned());
        let unit = render_systemd_unit(&exe, data_dir, bind, &path_env);
        fs::write(&unit_path, unit)?;
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        let status = Command::new("systemctl")
            .args(["--user", "enable", "--now", "hespa.service"])
            .status()
            .context("failed invoking systemctl")?;
        if !status.success() {
            bail!("systemctl enable --now failed with status {status}");
        }
        Ok(unit_path)
    } else {
        bail!("automatic service installation is supported on macOS (launchd) and Linux (systemd)");
    }
}

pub fn uninstall_service() -> Result<()> {
    let base = BaseDirs::new().context("could not resolve home directory")?;
    let home = base.home_dir();

    if cfg!(target_os = "macos") {
        let plist_path = home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        if plist_path.exists() {
            let bootout_ok = macos_gui_domain().is_some_and(|domain| {
                Command::new("launchctl")
                    .args(["bootout", &domain])
                    .arg(&plist_path)
                    .status()
                    .is_ok_and(|s| s.success())
            });
            if !bootout_ok {
                let _ = Command::new("launchctl")
                    .args(["unload", "-w"])
                    .arg(&plist_path)
                    .status();
            }
            fs::remove_file(&plist_path)?;
            println!("Uninstalled LaunchAgent ({}).", plist_path.display());
        } else {
            println!("LaunchAgent is not installed.");
        }
        Ok(())
    } else if cfg!(target_os = "linux") {
        let unit_path = home
            .join(".config")
            .join("systemd")
            .join("user")
            .join("hespa.service");
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", "hespa.service"])
            .status();
        if unit_path.exists() {
            fs::remove_file(&unit_path)?;
            let _ = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .status();
            println!("Uninstalled systemd unit ({}).", unit_path.display());
        } else {
            println!("systemd unit is not installed.");
        }
        Ok(())
    } else {
        bail!("automatic service management is supported on macOS and Linux");
    }
}

/// Restarts the installed background service so a new binary takes effect, but
/// only when that service runs `exe` (never a different Hespa install).
///
/// Returns `Ok(true)` when a launchd/systemd service was restarted, `Ok(false)` when
/// no matching service is installed or running.
pub fn restart_service(exe: &Path) -> Result<bool> {
    let base = BaseDirs::new().context("could not resolve home directory")?;
    let home = base.home_dir();
    if cfg!(target_os = "macos") {
        let plist_path = home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        let runs_exe = fs::read_to_string(&plist_path)
            .is_ok_and(|raw| raw.contains(&xml_escape(&exe.to_string_lossy())));
        if !runs_exe {
            return Ok(false);
        }
        let Some(domain) = macos_gui_domain() else {
            return Ok(false);
        };
        let status = Command::new("launchctl")
            .args(["kickstart", "-k", &format!("{domain}/{LAUNCHD_LABEL}")])
            .status()
            .context("failed invoking launchctl")?;
        Ok(status.success())
    } else if cfg!(target_os = "linux") {
        let unit_path = home
            .join(".config")
            .join("systemd")
            .join("user")
            .join("hespa.service");
        let runs_exe = fs::read_to_string(&unit_path)
            .is_ok_and(|raw| raw.contains(exe.to_string_lossy().as_ref()));
        if !runs_exe {
            return Ok(false);
        }
        let active = Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", "hespa.service"])
            .status()
            .is_ok_and(|s| s.success());
        if !active {
            return Ok(false);
        }
        let status = Command::new("systemctl")
            .args(["--user", "restart", "hespa.service"])
            .status()
            .context("failed invoking systemctl")?;
        Ok(status.success())
    } else {
        Ok(false)
    }
}

pub fn service_status() -> Result<()> {
    let base = BaseDirs::new().context("could not resolve home directory")?;
    let home = base.home_dir();

    if cfg!(target_os = "macos") {
        let plist_path = home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        println!(
            "LaunchAgent    : {} ({})",
            if plist_path.exists() {
                "installed"
            } else {
                "not installed"
            },
            plist_path.display()
        );
        Ok(())
    } else if cfg!(target_os = "linux") {
        let unit_path = home
            .join(".config")
            .join("systemd")
            .join("user")
            .join("hespa.service");
        println!(
            "systemd unit   : {} ({})",
            if unit_path.exists() {
                "installed"
            } else {
                "not installed"
            },
            unit_path.display()
        );
        Ok(())
    } else {
        println!("Service status : unsupported platform");
        Ok(())
    }
}

fn macos_gui_domain() -> Option<String> {
    let out = Command::new("id").arg("-u").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let uid = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if uid.is_empty() {
        None
    } else {
        Some(format!("gui/{uid}"))
    }
}

fn render_systemd_unit(exe: &Path, data_dir: &Path, bind: &str, path_env: &str) -> String {
    let escaped_path = path_env.replace('"', "\\\"");
    format!(
        "[Unit]\nDescription=Hespa Agent Harness Daemon\nAfter=network-online.target\n\n\
         [Service]\nEnvironment=\"PATH={escaped_path}\"\n\
         ExecStart=\"{}\" --data-dir \"{}\" daemon --bind {} run\n\
         Restart=on-failure\nRestartSec=3\n\n\
         [Install]\nWantedBy=default.target\n",
        exe.display(),
        data_dir.display(),
        bind,
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escape_escapes_special_chars() {
        assert_eq!(
            xml_escape(r#"a & b <c> "d" 'e'"#),
            "a &amp; b &lt;c&gt; &quot;d&quot; &apos;e&apos;"
        );
    }

    #[test]
    fn systemd_unit_quotes_exe_and_exports_path() {
        let unit = render_systemd_unit(
            Path::new("/home/alice/my apps/hespa"),
            Path::new("/home/alice/.local/share/hespa"),
            "127.0.0.1:7420",
            "/usr/local/bin:/usr/bin",
        );
        assert!(unit.contains("Environment=\"PATH=/usr/local/bin:/usr/bin\""));
        assert!(unit.contains(
            "ExecStart=\"/home/alice/my apps/hespa\" --data-dir \"/home/alice/.local/share/hespa\" daemon --bind 127.0.0.1:7420 run"
        ));
    }
}
