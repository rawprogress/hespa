//! Picks the best URL another device can use to reach the daemon: `[remote] public_url`,
//! then the Tailscale MagicDNS name or Tailscale IP (when `tailscale` is on `PATH`), then
//! the LAN address, then loopback (with a warning).

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::time::Duration;

use hespa_proto::ReachableUrlSource;
use serde::Deserialize;
use tokio::process::Command;

/// A reachable base URL with where it came from and any caveats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reachable {
    pub base_url: String,
    pub source: ReachableUrlSource,
    pub warnings: Vec<String>,
}

/// What `tailscale status --json` says about this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleSelf {
    /// MagicDNS name without the trailing dot (e.g. `box.tailnet-name.ts.net`).
    pub dns_name: Option<String>,
    pub ips: Vec<IpAddr>,
}

#[derive(Debug, Deserialize)]
struct StatusJson {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "Self")]
    self_node: Option<SelfNode>,
}

#[derive(Debug, Deserialize)]
struct SelfNode {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
}

/// Parses `tailscale status --json` output (only a running backend counts).
pub fn parse_tailscale_status(json: &[u8]) -> Option<TailscaleSelf> {
    let status: StatusJson = serde_json::from_slice(json).ok()?;
    if status.backend_state != "Running" {
        return None;
    }
    let node = status.self_node?;
    let dns_name =
        Some(node.dns_name.trim().trim_end_matches('.').to_owned()).filter(|s| !s.is_empty());
    let ips = node
        .tailscale_ips
        .iter()
        .filter_map(|ip| ip.parse().ok())
        .collect();
    Some(TailscaleSelf { dns_name, ips })
}

/// Runs `tailscale status --json` when `tailscale` is on `PATH` (2 s timeout).
pub async fn detect_tailscale() -> Option<TailscaleSelf> {
    let mut cmd = Command::new("tailscale");
    cmd.args(["status", "--json"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(2), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_tailscale_status(&out.stdout)
}

/// The machine's primary LAN address (routing-table lookup via an unconnected UDP
/// socket; no packet is sent).
pub fn detect_lan_ip() -> Option<IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    // TEST-NET-1 (RFC 5737): `connect` on UDP only selects a route.
    sock.connect("192.0.2.1:80").ok()?;
    let ip = sock.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

fn host_for(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

const HTTPS_HINT: &str = "Plain http works for chat, but Web Push notifications and installing the app need HTTPS. Put the daemon behind `tailscale serve` (or another TLS proxy) and set `[remote] public_url`.";

/// Pure URL choice (tested without touching the network).
pub fn choose(
    public_url: Option<&str>,
    listen: Option<SocketAddr>,
    tailscale: Option<&TailscaleSelf>,
    lan_ip: Option<IpAddr>,
) -> Reachable {
    if let Some(url) = public_url.map(str::trim).filter(|s| !s.is_empty()) {
        let base_url = url.trim_end_matches('/').to_owned();
        let mut warnings = Vec::new();
        if !base_url.starts_with("https://") {
            warnings.push(HTTPS_HINT.to_owned());
        }
        return Reachable {
            base_url,
            source: ReachableUrlSource::Configured,
            warnings,
        };
    }

    let port = listen.map_or(7420, |a| a.port());
    let bind_ip = listen.map(|a| a.ip());
    let loopback_url = format!("http://127.0.0.1:{port}");

    match bind_ip {
        Some(ip) if ip.is_loopback() => {
            let hint = if tailscale.is_some() {
                format!(
                    "The daemon only listens on {ip}, so other devices cannot reach it. Run `tailscale serve --bg {port}` and set `[remote] public_url` to the https URL it prints, or bind the daemon to your Tailscale IP (`hespa daemon --bind <tailscale-ip>:{port}`)."
                )
            } else {
                format!(
                    "The daemon only listens on {ip}, so other devices cannot reach it. Bind it to a reachable address (e.g. `hespa daemon --bind 0.0.0.0:{port}` on a trusted network) or set `[remote] public_url`."
                )
            };
            Reachable {
                base_url: loopback_url,
                source: ReachableUrlSource::Loopback,
                warnings: vec![hint],
            }
        }
        Some(ip) if !ip.is_unspecified() => {
            let in_tailnet = tailscale.is_some_and(|ts| ts.ips.contains(&ip));
            let (host, source) = match tailscale.and_then(|ts| ts.dns_name.clone()) {
                Some(name) if in_tailnet => (name, ReachableUrlSource::Tailscale),
                _ if in_tailnet => (host_for(ip), ReachableUrlSource::Tailscale),
                _ => (host_for(ip), ReachableUrlSource::Bind),
            };
            Reachable {
                base_url: format!("http://{host}:{port}"),
                source,
                warnings: vec![HTTPS_HINT.to_owned()],
            }
        }
        _ => {
            // Wildcard bind (or unknown): prefer the tailnet, then the LAN.
            if let Some(ts) = tailscale {
                let host = ts
                    .dns_name
                    .clone()
                    .or_else(|| ts.ips.iter().find(|ip| ip.is_ipv4()).copied().map(host_for));
                if let Some(host) = host {
                    return Reachable {
                        base_url: format!("http://{host}:{port}"),
                        source: ReachableUrlSource::Tailscale,
                        warnings: vec![HTTPS_HINT.to_owned()],
                    };
                }
            }
            if let Some(ip) = lan_ip {
                return Reachable {
                    base_url: format!("http://{}:{port}", host_for(ip)),
                    source: ReachableUrlSource::Lan,
                    warnings: vec![
                        "Using the LAN address: the phone must be on the same network. Tailscale (detected via `tailscale` on PATH) gives access from anywhere.".to_owned(),
                        HTTPS_HINT.to_owned(),
                    ],
                };
            }
            Reachable {
                base_url: loopback_url,
                source: ReachableUrlSource::Loopback,
                warnings: vec![
                    "No Tailscale or LAN address found: other devices cannot reach this URL. Set `[remote] public_url`.".to_owned(),
                ],
            }
        }
    }
}

/// Fixed example URL for `--demo` / `--replay` daemons: they never run `tailscale` or look
/// up the LAN address, so the pairing dialog cannot reveal the machine's tailnet name or IP.
pub fn demo(listen: Option<SocketAddr>) -> Reachable {
    let port = listen.map_or(7420, |a| a.port());
    Reachable {
        base_url: format!(
            "http://{}.tail-example.ts.net:{port}",
            hespa_proto::DEMO_HOST_NAME
        ),
        source: ReachableUrlSource::Tailscale,
        warnings: vec![
            "Demo mode: this is an example address. The network is not probed, and other devices cannot reach the demo daemon.".to_owned(),
        ],
    }
}

/// Detects the best reachable URL (runs `tailscale` only when the choice depends on it).
pub async fn detect(public_url: Option<&str>, listen: Option<SocketAddr>) -> Reachable {
    if public_url.is_some_and(|u| !u.trim().is_empty()) {
        return choose(public_url, listen, None, None);
    }
    let tailscale = detect_tailscale().await;
    let needs_lan = listen.is_none_or(|a| a.ip().is_unspecified()) && tailscale.is_none();
    let lan = if needs_lan { detect_lan_ip() } else { None };
    choose(public_url, listen, tailscale.as_ref(), lan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts() -> TailscaleSelf {
        TailscaleSelf {
            dns_name: Some("box.example-tailnet.ts.net".to_owned()),
            ips: vec!["100.101.102.103".parse().unwrap()],
        }
    }

    #[test]
    fn demo_url_is_a_fixed_example_on_the_listen_port() {
        let r = demo(Some("127.0.0.1:7430".parse().unwrap()));
        assert_eq!(r.base_url, "http://macbook-pro.tail-example.ts.net:7430");
        assert_eq!(r.source, ReachableUrlSource::Tailscale);
        assert!(r.warnings[0].starts_with("Demo mode"));
        assert!(demo(None).base_url.ends_with(":7420"));
    }

    #[test]
    fn configured_public_url_wins() {
        let r = choose(
            Some("https://box.example-tailnet.ts.net/"),
            Some("127.0.0.1:7420".parse().unwrap()),
            Some(&ts()),
            None,
        );
        assert_eq!(r.base_url, "https://box.example-tailnet.ts.net");
        assert_eq!(r.source, ReachableUrlSource::Configured);
        assert!(r.warnings.is_empty());

        let plain = choose(Some("http://10.0.0.5:7420"), None, None, None);
        assert_eq!(plain.warnings.len(), 1);
    }

    #[test]
    fn wildcard_bind_prefers_magicdns_then_lan_then_loopback() {
        let any: SocketAddr = "0.0.0.0:7420".parse().unwrap();
        let r = choose(
            None,
            Some(any),
            Some(&ts()),
            Some("192.168.1.20".parse().unwrap()),
        );
        assert_eq!(r.base_url, "http://box.example-tailnet.ts.net:7420");
        assert_eq!(r.source, ReachableUrlSource::Tailscale);

        let no_dns = TailscaleSelf {
            dns_name: None,
            ..ts()
        };
        let r = choose(None, Some(any), Some(&no_dns), None);
        assert_eq!(r.base_url, "http://100.101.102.103:7420");

        let r = choose(None, Some(any), None, Some("192.168.1.20".parse().unwrap()));
        assert_eq!(r.base_url, "http://192.168.1.20:7420");
        assert_eq!(r.source, ReachableUrlSource::Lan);

        let r = choose(None, Some(any), None, None);
        assert_eq!(r.source, ReachableUrlSource::Loopback);
        assert!(!r.warnings.is_empty());
    }

    #[test]
    fn loopback_bind_warns_and_suggests_tailscale_serve() {
        let r = choose(
            None,
            Some("127.0.0.1:7420".parse().unwrap()),
            Some(&ts()),
            None,
        );
        assert_eq!(r.base_url, "http://127.0.0.1:7420");
        assert_eq!(r.source, ReachableUrlSource::Loopback);
        assert!(r.warnings[0].contains("tailscale serve --bg 7420"));
    }

    #[test]
    fn specific_bind_uses_magicdns_for_tailscale_ips() {
        let r = choose(
            None,
            Some("100.101.102.103:7420".parse().unwrap()),
            Some(&ts()),
            None,
        );
        assert_eq!(r.base_url, "http://box.example-tailnet.ts.net:7420");
        let r = choose(
            None,
            Some("10.1.2.3:8000".parse().unwrap()),
            Some(&ts()),
            None,
        );
        assert_eq!(r.base_url, "http://10.1.2.3:8000");
        assert_eq!(r.source, ReachableUrlSource::Bind);
        let r = choose(None, Some("[fd7a::1]:7420".parse().unwrap()), None, None);
        assert_eq!(r.base_url, "http://[fd7a::1]:7420");
    }

    #[test]
    fn parses_tailscale_status_json() {
        let json = br#"{"BackendState":"Running","Self":{"DNSName":"box.example-tailnet.ts.net.","TailscaleIPs":["100.101.102.103","fd7a:115c:a1e0::1"]}}"#;
        let parsed = parse_tailscale_status(json).unwrap();
        assert_eq!(
            parsed.dns_name.as_deref(),
            Some("box.example-tailnet.ts.net")
        );
        assert_eq!(parsed.ips.len(), 2);
        let stopped = br#"{"BackendState":"Stopped","Self":{"DNSName":"x.","TailscaleIPs":[]}}"#;
        assert!(parse_tailscale_status(stopped).is_none());
        assert!(parse_tailscale_status(b"not json").is_none());
    }
}
