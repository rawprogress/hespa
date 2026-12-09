//! `hespa pair`, `hespa auth …` and `hespa notify …`: pair phones and other browsers
//! with the Web PWA, manage signed-in devices, and test notifications.

use std::collections::HashSet;
use std::io::IsTerminal;
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::{Local, Utc};
use clap::Subcommand;
use hespa_proto::{
    ClientFrame, PairingInfo, RemoteNotifyStatus, ServerFrame, WebSessionInfo, WebSessionOrigin,
};

use crate::client::{WsStream, connect_and_hello, recv_frame, send_frame};

#[derive(Debug, Subcommand)]
pub enum AuthAction {
    /// List signed-in Web PWA devices (phones, tablets, other browsers).
    Sessions,
    /// Sign out a Web PWA device by id (see `hespa auth sessions`), or all with `--all`.
    Revoke {
        /// Device id from `hespa auth sessions`.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        id: Option<String>,
        /// Sign out every device.
        #[arg(long)]
        all: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum NotifyAction {
    /// Send a test notification through every configured channel (desktop, ntfy, Web Push).
    Test,
}

async fn list_sessions(ws: &mut WsStream) -> Result<(Vec<WebSessionInfo>, RemoteNotifyStatus)> {
    send_frame(ws, &ClientFrame::ListWebSessions).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::WebSessions { sessions, notify } => return Ok((sessions, notify)),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// Renders QR modules for a terminal: white-on-black half blocks on a TTY, plain
/// half blocks otherwise.
fn print_qr(rows: &[String]) {
    let lines = hespa_tui::qr::half_block_lines(rows, 2);
    let tty = std::io::stdout().is_terminal();
    for line in lines {
        if tty {
            println!("  \x1b[97;40m{line}\x1b[0m");
        } else {
            println!("  {line}");
        }
    }
}

fn format_remaining(secs: i64) -> String {
    let secs = secs.max(0);
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// `hespa pair`: creates a one-time pairing code and shows it as a QR code.
pub async fn run_pair(
    ws_url: &str,
    ttl_secs: Option<u64>,
    no_wait: bool,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(ws_url).await?;
    let (before, _) = list_sessions(&mut ws).await?;
    let known: HashSet<String> = before.into_iter().map(|s| s.id).collect();

    send_frame(&mut ws, &ClientFrame::CreatePairing { ttl_secs }).await?;
    let pairing: PairingInfo = loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::PairingCreated { pairing } => break pairing,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };

    if json_output {
        let mut value = serde_json::to_value(&pairing)?;
        if let Some(obj) = value.as_object_mut() {
            obj.remove("qr");
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }

    let remaining = (pairing.expires_at - Utc::now()).num_seconds();
    println!("Scan with your phone's camera to sign in to Hespa:\n");
    print_qr(&pairing.qr);
    println!();
    println!("  URL    {}", pairing.url);
    println!(
        "  Code   {}   (single use, expires in {} at {})",
        pairing.display_code(),
        format_remaining(remaining),
        pairing.expires_at.with_timezone(&Local).format("%H:%M:%S")
    );
    println!("  Via    {}", pairing.source.label());
    println!(
        "\nNo camera? Open {} on the device and enter the code.",
        pairing.base_url
    );
    for warning in &pairing.warnings {
        println!("\nNote: {warning}");
    }

    if no_wait {
        return Ok(());
    }
    println!("\nWaiting for the device to sign in (Ctrl+C to stop)…");
    loop {
        if Utc::now() >= pairing.expires_at {
            bail!("the pairing code expired before a device used it; run `hespa pair` again");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let (sessions, _) = list_sessions(&mut ws).await?;
        if let Some(new) = sessions
            .iter()
            .find(|s| !known.contains(&s.id) && s.origin == WebSessionOrigin::Pairing)
        {
            println!("Paired: {} (device id {}).", new.label, new.id);
            return Ok(());
        }
    }
}

fn print_sessions(sessions: &[WebSessionInfo], notify: &RemoteNotifyStatus) {
    if sessions.is_empty() {
        println!("No signed-in devices. Pair one with `hespa pair`.");
    } else {
        println!(
            "{:<10} {:<24} {:<8} {:<17} {:<17} PUSH",
            "ID", "DEVICE", "VIA", "LAST SEEN", "EXPIRES"
        );
        for s in sessions {
            println!(
                "{:<10} {:<24} {:<8} {:<17} {:<17} {}",
                s.id,
                s.label,
                s.origin.as_str(),
                s.last_seen_at
                    .with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M"),
                s.expires_at.with_timezone(&Local).format("%Y-%m-%d %H:%M"),
                if s.push_subscriptions > 0 {
                    "on"
                } else {
                    "off"
                },
            );
        }
    }
    println!(
        "\nNotifications: web push {} ({} subscription{}), ntfy {}{}",
        if notify.web_push {
            "enabled"
        } else {
            "disabled"
        },
        notify.push_subscriptions,
        if notify.push_subscriptions == 1 {
            ""
        } else {
            "s"
        },
        if notify.ntfy { "on" } else { "off" },
        notify
            .quiet_hours
            .as_deref()
            .map(|q| format!(
                ", quiet hours {q}{}",
                if notify.quiet_now { " (now)" } else { "" }
            ))
            .unwrap_or_default(),
    );
}

/// `hespa auth sessions` / `hespa auth revoke`.
pub async fn run_auth(ws_url: &str, action: AuthAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(ws_url).await?;
    match action {
        AuthAction::Sessions => {
            let (sessions, notify) = list_sessions(&mut ws).await?;
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "sessions": sessions, "notify": notify })
                    )?
                );
            } else {
                print_sessions(&sessions, &notify);
            }
            Ok(())
        }
        AuthAction::Revoke { id, all } => {
            let id = if all {
                "all".to_owned()
            } else {
                id.unwrap_or_default()
            };
            send_frame(&mut ws, &ClientFrame::RevokeWebSession { id: id.clone() }).await?;
            let (sessions, notify) = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::WebSessions { sessions, notify } => break (sessions, notify),
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "revoked": id, "sessions": sessions })
                    )?
                );
            } else {
                if all {
                    println!("Signed out every device.");
                } else {
                    println!("Signed out device {id}.");
                }
                print_sessions(&sessions, &notify);
            }
            Ok(())
        }
    }
}

/// `hespa notify test`.
pub async fn run_notify(ws_url: &str, action: NotifyAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(ws_url).await?;
    match action {
        NotifyAction::Test => {
            send_frame(&mut ws, &ClientFrame::SendTestNotification).await?;
            let channels = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::TestNotificationSent { channels } => break channels,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&channels)?);
            } else if channels.is_empty() {
                println!(
                    "No notification channel accepted the test. Enable desktop notifications, set `[notifications] ntfy_url`, or turn on push in the Web PWA (Settings → Devices)."
                );
            } else {
                println!("Test notification sent via: {}", channels.join(", "));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_time_is_minutes_and_seconds() {
        assert_eq!(format_remaining(300), "5:00");
        assert_eq!(format_remaining(61), "1:01");
        assert_eq!(format_remaining(-5), "0:00");
    }
}
