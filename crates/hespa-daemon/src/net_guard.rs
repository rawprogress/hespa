//! SSRF guard for outbound fetches of operator- or agent-supplied URLs.
//!
//! Used by `hespa library install` (remote skills) and Playbook source ingestion.
//! Every fetch:
//!
//! 1. rejects local/metadata host names and non-public IP literals,
//! 2. resolves the host **once** and requires *every* returned address to be public,
//! 3. connects only to those validated addresses (DNS pinning via a per-hop client
//!    with `resolve_to_addrs`, so a second, rebinding DNS answer is never used),
//! 4. never follows redirects automatically: each `Location` hop is re-validated
//!    and re-pinned from step 1, up to a small hop limit, and
//! 5. bypasses system HTTP proxies, which would otherwise resolve the host themselves.
//!
//! Operators behind a mandatory proxy can opt in with `[network] fetch_via_proxy = true`.
//! The proxy then resolves host names, so DNS pinning (step 3) cannot apply; the URL
//! host and every redirect hop are still validated (steps 1, 2 when local DNS answers,
//! and 4).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::timeout;

/// Timeout for a single DNS resolution.
pub(crate) const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum number of redirect hops followed by [`guarded_get`].
pub(crate) const MAX_REDIRECTS: usize = 5;

/// `[network] fetch_via_proxy` (default `false`), applied once at daemon start.
static FETCH_VIA_PROXY: AtomicBool = AtomicBool::new(false);

/// Applies the operator's `[network] fetch_via_proxy` setting.
pub(crate) fn set_fetch_via_proxy(via_proxy: bool) {
    FETCH_VIA_PROXY.store(via_proxy, Ordering::SeqCst);
}

/// Whether library/Playbook fetches go through the system HTTP(S) proxy.
pub(crate) fn fetch_via_proxy() -> bool {
    FETCH_VIA_PROXY.load(Ordering::SeqCst)
}

/// Returns `true` if `ip` is not a globally routable unicast address: loopback,
/// RFC 1918 private, link-local / cloud metadata (`169.254.0.0/16`), CGNAT
/// (`100.64.0.0/10`, also used by Tailscale), "this network" (`0.0.0.0/8`),
/// IETF protocol assignments, benchmarking, reserved, broadcast, multicast,
/// documentation ranges, IPv6 ULA / link-local / site-local, and IPv4 addresses
/// embedded in IPv4-mapped, IPv4-compatible, NAT64 or 6to4 IPv6 addresses.
pub(crate) fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

fn is_blocked_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || a == 0 // 0.0.0.0/8 "this network"
        || (a == 100 && (b & 0b1100_0000) == 64) // 100.64.0.0/10 CGNAT / Tailscale
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24 IETF protocol assignments
        || (a == 198 && (b & 0xfe) == 18) // 198.18.0.0/15 benchmarking
        || a >= 240 // 240.0.0.0/4 reserved
}

fn is_blocked_ipv6(v6: Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_blocked_ipv4(mapped);
    }
    let seg = v6.segments();
    // IPv4-compatible `::a.b.c.d` (deprecated, but still routed by some stacks).
    if seg[..6].iter().all(|s| *s == 0) {
        return true;
    }
    // NAT64 `64:ff9b::/96` and `64:ff9b:1::/48` embed an IPv4 address.
    if seg[0] == 0x64 && seg[1] == 0xff9b {
        let embedded = Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            (seg[6] & 0xff) as u8,
            (seg[7] >> 8) as u8,
            (seg[7] & 0xff) as u8,
        );
        return seg[2] == 1 || is_blocked_ipv4(embedded);
    }
    // 6to4 `2002::/16` embeds an IPv4 address in segments 1–2.
    if seg[0] == 0x2002 {
        let embedded = Ipv4Addr::new(
            (seg[1] >> 8) as u8,
            (seg[1] & 0xff) as u8,
            (seg[2] >> 8) as u8,
            (seg[2] & 0xff) as u8,
        );
        return is_blocked_ipv4(embedded);
    }
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || (seg[0] & 0xfe00) == 0xfc00 // ULA fc00::/7
        || (seg[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        || (seg[0] & 0xffc0) == 0xfec0 // site-local fec0::/10 (deprecated)
        || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation 2001:db8::/32
        || (seg[0] == 0x0100 && seg[1..4].iter().all(|s| *s == 0)) // discard 100::/64
}

/// Rejects host names that always point at the local machine or cloud metadata.
pub(crate) fn check_host_name(host: &str) -> Result<(), String> {
    let lower = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower == "metadata"
    {
        return Err(format!("refusing local or metadata host `{lower}`"));
    }
    Ok(())
}

/// Validates the URL's scheme, credentials and host name, then resolves it once and
/// returns the validated socket addresses to pin the connection to.
///
/// Fails if *any* resolved address is non-public, so a DNS answer mixing a public
/// and a private address can never be used to reach the private one.
pub(crate) async fn resolve_public_addrs(
    url: &reqwest::Url,
    allowed_schemes: &[&str],
) -> Result<Vec<SocketAddr>, String> {
    resolve_addrs_with(url, allowed_schemes, is_blocked_ip, true).await
}

/// Like [`resolve_public_addrs`], but for proxied fetches: the proxy resolves the
/// host, so a failed *local* lookup is tolerated (returns no addresses). Any address
/// local DNS does return must still be public.
pub(crate) async fn validate_proxied_target(
    url: &reqwest::Url,
    allowed_schemes: &[&str],
) -> Result<(), String> {
    resolve_addrs_with(url, allowed_schemes, is_blocked_ip, false)
        .await
        .map(|_| ())
}

async fn resolve_addrs_with(
    url: &reqwest::Url,
    allowed_schemes: &[&str],
    is_blocked: fn(IpAddr) -> bool,
    dns_required: bool,
) -> Result<Vec<SocketAddr>, String> {
    if !allowed_schemes.contains(&url.scheme()) {
        return Err(format!(
            "refusing URL scheme `{}` (allowed: {})",
            url.scheme(),
            allowed_schemes.join(", ")
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("refusing URL with embedded credentials".to_owned());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "URL is missing a host".to_owned())?;
    check_host_name(host)?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let port = url
        .port_or_known_default()
        .ok_or_else(|| format!("URL `{url}` has no known port"))?;

    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if is_blocked(ip) {
            return Err(format!("refusing private/loopback IP address `{ip}`"));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let lookup = timeout(
        DNS_LOOKUP_TIMEOUT,
        tokio::net::lookup_host((bare_host, port)),
    )
    .await
    .map_err(|_| format!("DNS lookup timed out for `{bare_host}`"))
    .and_then(|res| res.map_err(|e| format!("DNS lookup failed for `{bare_host}`: {e}")));
    let addrs: Vec<SocketAddr> = match lookup {
        Ok(addrs) => addrs.collect(),
        Err(_) if !dns_required => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    if addrs.is_empty() && dns_required {
        return Err(format!(
            "DNS lookup returned no addresses for `{bare_host}`"
        ));
    }
    if let Some(bad) = addrs.iter().find(|a| is_blocked(a.ip())) {
        return Err(format!(
            "refusing `{bare_host}`: resolved to non-public IP `{}`",
            bad.ip()
        ));
    }
    Ok(addrs)
}

/// Builds a client that connects to `url`'s host only via the validated `addrs`,
/// never follows redirects and never goes through an HTTP proxy.
pub(crate) fn pinned_client(
    url: &reqwest::Url,
    addrs: &[SocketAddr],
    request_timeout: Duration,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(request_timeout);
    if let Some(host) = url.host_str()
        && host.parse::<IpAddr>().is_err()
        && !host.starts_with('[')
    {
        builder = builder.resolve_to_addrs(host, addrs);
    }
    builder
        .build()
        .map_err(|e| format!("failed building pinned HTTP client: {e}"))
}

/// Builds a client for `[network] fetch_via_proxy = true`: it uses the system proxy
/// settings and never follows redirects (each hop is validated by [`guarded_get`]).
fn proxied_client(request_timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(request_timeout)
        .build()
        .map_err(|e| format!("failed building HTTP client: {e}"))
}

/// Options for [`guarded_get`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct GuardOptions<'a> {
    /// Allowed URL schemes for the initial URL and every redirect hop.
    allowed_schemes: &'a [&'a str],
    /// Per-request timeout (headers; body reads are bounded separately).
    request_timeout: Duration,
    /// Optional `User-Agent` header.
    user_agent: Option<&'a str>,
    /// Extra request headers (e.g. `If-None-Match` for conditional fetches).
    headers: &'a [(&'a str, &'a str)],
    /// Address policy; always [`is_blocked_ip`] outside of unit tests.
    is_blocked: fn(IpAddr) -> bool,
    /// Route through the system proxy (`[network] fetch_via_proxy`); disables pinning.
    via_proxy: bool,
}

impl<'a> GuardOptions<'a> {
    pub(crate) fn new(allowed_schemes: &'a [&'a str], request_timeout: Duration) -> Self {
        Self {
            allowed_schemes,
            request_timeout,
            user_agent: None,
            headers: &[],
            is_blocked: is_blocked_ip,
            via_proxy: fetch_via_proxy(),
        }
    }

    pub(crate) fn user_agent(mut self, user_agent: Option<&'a str>) -> Self {
        self.user_agent = user_agent;
        self
    }

    /// Test-only: allow `127.0.0.1` so unit tests can use a local server.
    #[cfg(test)]
    pub(crate) fn allow_ipv4_loopback(mut self) -> Self {
        self.is_blocked = |ip| ip != IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        self
    }

    pub(crate) fn headers(mut self, headers: &'a [(&'a str, &'a str)]) -> Self {
        self.headers = headers;
        self
    }
}

/// Performs a `GET` with DNS pinning (unless `fetch_via_proxy` is set) and per-hop
/// redirect re-validation.
///
/// Returns the final non-redirect response together with its URL.
pub(crate) async fn guarded_get(
    raw_url: &str,
    opts: GuardOptions<'_>,
) -> Result<(reqwest::Response, reqwest::Url), String> {
    let mut current = reqwest::Url::parse(raw_url.trim())
        .map_err(|e| format!("invalid URL `{}`: {e}", raw_url.trim()))?;
    for _ in 0..=MAX_REDIRECTS {
        let addrs = resolve_addrs_with(
            &current,
            opts.allowed_schemes,
            opts.is_blocked,
            !opts.via_proxy,
        )
        .await?;
        let client = if opts.via_proxy {
            proxied_client(opts.request_timeout)?
        } else {
            pinned_client(&current, &addrs, opts.request_timeout)?
        };
        let mut req = client.get(current.clone());
        if let Some(ua) = opts.user_agent {
            req = req.header(reqwest::header::USER_AGENT, ua);
        }
        for (name, value) in opts.headers {
            req = req.header(*name, *value);
        }
        let resp = timeout(opts.request_timeout, req.send())
            .await
            .map_err(|_| format!("HTTP request timed out for {current}"))?
            .map_err(|e| format!("failed fetching {current}: {}", e.without_url()))?;

        // `304 Not Modified` is a final answer to a conditional request, not a redirect.
        if resp.status().is_redirection() && resp.status() != reqwest::StatusCode::NOT_MODIFIED {
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    format!(
                        "HTTP {} redirect without a valid Location header for {current}",
                        resp.status()
                    )
                })?;
            current = current
                .join(location)
                .map_err(|e| format!("invalid redirect URL `{location}`: {e}"))?;
            continue;
        }
        return Ok((resp, current));
    }
    Err(format!(
        "too many HTTP redirects (> {MAX_REDIRECTS}) while fetching {raw_url}"
    ))
}

/// Streams a response body into memory with a strict byte cap and timeout.
pub(crate) async fn read_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
    read_timeout: Duration,
    label: &str,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "{label} exceeds maximum allowed size ({len} bytes > {max_bytes} bytes)"
        ));
    }

    let initial_cap = resp
        .content_length()
        .map(|l| {
            usize::try_from(l)
                .unwrap_or(max_bytes)
                .min(max_bytes)
                .min(1024 * 1024)
        })
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);

    timeout(read_timeout, async {
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("failed reading {label}: {}", e.without_url()))?
        {
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(format!(
                    "{label} exceeds maximum allowed size ({max_bytes} bytes)"
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|_| format!("timed out reading {label}"))??;

    Ok(buf)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn blocks_non_public_ranges_including_cgnat_and_embedded_ipv4() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.100.100.100",
            "100.127.255.254",
            "0.0.0.0",
            "0.1.2.3",
            "192.0.0.170",
            "198.18.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:0001::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "2001:db8::1",
            "ff02::1",
        ] {
            let parsed: IpAddr = ip.parse().unwrap();
            assert!(is_blocked_ip(parsed), "expected {ip} to be blocked");
        }
        for ip in [
            "1.1.1.1",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.1",
            "2606:4700:4700::1111",
            "64:ff9b::101:101",
        ] {
            let parsed: IpAddr = ip.parse().unwrap();
            assert!(!is_blocked_ip(parsed), "expected {ip} to be allowed");
        }
    }

    #[tokio::test]
    async fn resolve_rejects_local_hosts_schemes_and_credentials() {
        let https = &["https"];
        for bad in [
            "http://93.184.216.34/x",
            "https://localhost/x",
            "https://foo.localhost/x",
            "https://printer.local/x",
            "https://metadata.google.internal/x",
            "https://127.0.0.1/x",
            "https://[::1]/x",
            "https://100.101.102.103/x",
            "https://user:pw@93.184.216.34/x",
        ] {
            let url = reqwest::Url::parse(bad).unwrap();
            assert!(
                resolve_public_addrs(&url, https).await.is_err(),
                "expected {bad} to be rejected"
            );
        }
        let ok = reqwest::Url::parse("https://93.184.216.34/x").unwrap();
        let addrs = resolve_public_addrs(&ok, https).await.unwrap();
        assert_eq!(addrs, vec!["93.184.216.34:443".parse().unwrap()]);
    }

    #[tokio::test]
    async fn guarded_get_refuses_loopback_before_connecting() {
        // A live loopback server must never be contacted.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let opts = GuardOptions::new(&["http", "https"], Duration::from_secs(2));
        let err = guarded_get(&format!("http://{addr}/secret"), opts)
            .await
            .unwrap_err();
        assert!(err.contains("refusing"), "{err}");
    }

    /// Test policy: only `127.0.0.1` counts as "public"; everything else is blocked.
    fn only_v4_loopback_allowed(ip: IpAddr) -> bool {
        ip != IpAddr::V4(Ipv4Addr::LOCALHOST)
    }

    async fn spawn_server(app: axum::Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    #[tokio::test]
    async fn guarded_get_revalidates_every_redirect_hop() {
        use axum::http::{StatusCode, header};
        use axum::routing::get;
        let app = axum::Router::new()
            .route(
                "/to-private",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(header::LOCATION, "http://10.0.0.1/latest/meta-data/")],
                    )
                }),
            )
            .route(
                "/to-ok",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/ok")]) }),
            )
            .route("/ok", get(|| async { "fine" }))
            .route(
                "/loop",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/loop")]) }),
            );
        let addr = spawn_server(app).await;
        let mut opts = GuardOptions::new(&["http"], Duration::from_secs(5));
        opts.is_blocked = only_v4_loopback_allowed;

        let err = guarded_get(&format!("http://{addr}/to-private"), opts)
            .await
            .unwrap_err();
        assert!(err.contains("10.0.0.1"), "{err}");

        let (resp, final_url) = guarded_get(&format!("http://{addr}/to-ok"), opts)
            .await
            .unwrap();
        assert_eq!(final_url.path(), "/ok");
        assert_eq!(resp.text().await.unwrap(), "fine");

        let err = guarded_get(&format!("http://{addr}/loop"), opts)
            .await
            .unwrap_err();
        assert!(err.contains("too many HTTP redirects"), "{err}");

        // Redirects may not downgrade to a scheme outside the allowlist.
        let https_only = GuardOptions {
            allowed_schemes: &["https"],
            ..opts
        };
        let err = guarded_get(&format!("http://{addr}/ok"), https_only)
            .await
            .unwrap_err();
        assert!(err.contains("scheme"), "{err}");
    }

    #[tokio::test]
    async fn proxy_mode_still_validates_host_and_every_redirect_hop() {
        use axum::http::{StatusCode, header};
        use axum::routing::get;
        let app = axum::Router::new().route(
            "/to-metadata",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "http://169.254.169.254/latest/meta-data/")],
                )
            }),
        );
        let addr = spawn_server(app).await;
        let mut opts = GuardOptions::new(&["http"], Duration::from_secs(5));
        opts.is_blocked = only_v4_loopback_allowed;
        opts.via_proxy = true;

        // Blocked IP literal and local host names are refused without any request.
        for bad in [
            "http://10.0.0.1/",
            "http://localhost/",
            "http://printer.local/",
        ] {
            let err = guarded_get(bad, opts).await.unwrap_err();
            assert!(err.contains("refusing"), "{bad}: {err}");
        }
        // A redirect to a metadata address is refused even when proxied.
        let err = guarded_get(&format!("http://{addr}/to-metadata"), opts)
            .await
            .unwrap_err();
        assert!(err.contains("169.254.169.254"), "{err}");

        // Unresolvable hosts are left to the proxy instead of failing locally.
        let url = reqwest::Url::parse("https://hespa-proxy-test.invalid/x").unwrap();
        assert!(validate_proxied_target(&url, &["https"]).await.is_ok());
        assert!(resolve_public_addrs(&url, &["https"]).await.is_err());
    }

    #[tokio::test]
    async fn pinned_client_connects_only_to_the_validated_address() {
        use axum::routing::get;
        let app = axum::Router::new().route("/", get(|| async { "pinned" }));
        let addr = spawn_server(app).await;
        // `.invalid` never resolves via DNS, so success proves the pinned address was used.
        let url = reqwest::Url::parse(&format!("http://hespa-pin-test.invalid:{}/", addr.port()))
            .unwrap();
        let client = pinned_client(&url, &[addr], Duration::from_secs(5)).unwrap();
        let body = client.get(url).send().await.unwrap().text().await.unwrap();
        assert_eq!(body, "pinned");
    }
}
