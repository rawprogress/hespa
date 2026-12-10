use super::*;

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(super) fn is_loopback_host(host: &str) -> bool {
    let clean = host.trim().trim_start_matches('[').trim_end_matches(']');
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    clean
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

pub(super) fn parse_authority(
    raw: &str,
    default_port: Option<u16>,
) -> Option<(String, Option<u16>)> {
    let s = raw.trim();
    if s.is_empty()
        || s.contains('/')
        || s.contains('?')
        || s.contains('#')
        || s.contains('@')
        || s.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(rest) = s.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        if after.is_empty() {
            return Some((host.to_ascii_lowercase(), default_port));
        }
        let port_str = after.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok()?;
        return Some((host.to_ascii_lowercase(), Some(port)));
    }
    if let Some((host, port_str)) = s.rsplit_once(':') {
        if host.is_empty() || host.contains(':') {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((host.to_ascii_lowercase(), Some(port)));
    }
    Some((s.to_ascii_lowercase(), default_port))
}

pub(super) fn parse_origin(raw: &str) -> Option<(String, Option<u16>, u16)> {
    let trimmed = raw.trim();
    let (default_port, authority) = if let Some(rest) = trimmed.strip_prefix("http://") {
        (80u16, rest)
    } else {
        let rest = trimmed.strip_prefix("https://")?;
        (443u16, rest)
    };
    let (host, port) = parse_authority(authority, Some(default_port))?;
    Some((host, port, default_port))
}

/// Validates the `Origin` header (if present) against loopback and the `Host` header,
/// mitigating Cross-Site WebSocket Hijacking (CSWSH) and DNS rebinding.
pub(crate) fn validate_origin_header(
    headers: &HeaderMap,
    loopback_only: bool,
) -> Result<(), &'static str> {
    let Some(origin_val) = headers.get(header::ORIGIN) else {
        return Ok(());
    };
    let Ok(origin_str) = origin_val.to_str() else {
        return Err("invalid Origin header");
    };
    let Some((origin_host, origin_port, default_port)) = parse_origin(origin_str) else {
        return Err("malformed Origin header");
    };
    if loopback_only && !is_loopback_host(&origin_host) {
        return Err("cross-origin request rejected on loopback endpoint");
    }

    if let Some(host_str) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let Some((req_host, req_port)) = parse_authority(host_str, Some(default_port)) else {
            return Err("malformed Host header");
        };
        let same_host_port = origin_host == req_host && origin_port == req_port;
        let both_loopback_same_port = is_loopback_host(&origin_host)
            && is_loopback_host(&req_host)
            && origin_port == req_port;
        if !same_host_port && !both_loopback_same_port {
            return Err("cross-origin request rejected");
        }
    } else if !is_loopback_host(&origin_host) {
        return Err("cross-origin request rejected");
    }

    Ok(())
}

pub(super) fn extract_daemon_auth_token(
    headers: &HeaderMap,
    raw_query: Option<&str>,
) -> Option<String> {
    if let Some(tok) = bearer_token(headers) {
        return Some(tok.to_owned());
    }

    if let Some(query) = raw_query {
        for pair in query.split('&') {
            if let Some(val) = pair.strip_prefix("token=") {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }

    None
}

pub(super) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Whether the request carries the daemon auth token as a Bearer header.
pub(crate) fn bearer_token_matches(manager: &SessionManager, headers: &HeaderMap) -> bool {
    let expected = manager.auth_token();
    bearer_token(headers).is_some_and(|tok| constant_time_eq(tok.as_bytes(), expected.as_bytes()))
}

/// Whether a request must authenticate: non-loopback peers or `Host`, proxied and
/// cross-site requests, or a forced `HESPA_AUTH_TOKEN`.
pub(crate) fn daemon_auth_required(
    manager: &SessionManager,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
) -> bool {
    let peer_non_loopback = peer.is_some_and(|a| !a.ip().is_loopback());
    let host_non_loopback = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| parse_authority(h, None).is_none_or(|(host, _)| !is_loopback_host(&host)));
    let has_proxy_header = headers.contains_key("x-forwarded-for")
        || headers.contains_key("forwarded")
        || headers.contains_key("x-real-ip");
    let is_cross_site = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("cross-site"));

    peer_non_loopback
        || host_non_loopback
        || has_proxy_header
        || is_cross_site
        || manager.auth_token_env_forced()
}

/// Origin check plus authentication for daemon HTTP endpoints. Accepts the daemon auth
/// token (`Authorization: Bearer` or `?token=`) or a Web PWA session cookie
/// (`hespa_session`). Returns the public id of the Web PWA session when the request was
/// authenticated by its cookie.
pub(crate) fn check_daemon_http_security(
    manager: &SessionManager,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    raw_query: Option<&str>,
) -> Result<Option<String>, (StatusCode, &'static str)> {
    validate_origin_header(headers, false).map_err(|msg| (StatusCode::FORBIDDEN, msg))?;

    if !daemon_auth_required(manager, peer, headers) {
        return Ok(None);
    }

    let expected = manager.auth_token();
    let token_ok = extract_daemon_auth_token(headers, raw_query)
        .as_deref()
        .is_some_and(|tok| constant_time_eq(tok.as_bytes(), expected.as_bytes()));
    if token_ok {
        return Ok(None);
    }
    if let Some(session) = manager.remote().session_from_headers(headers) {
        return Ok(Some(session.id));
    }
    Err((
        StatusCode::UNAUTHORIZED,
        "missing or invalid daemon auth token",
    ))
}
