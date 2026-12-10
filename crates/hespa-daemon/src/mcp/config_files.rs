use super::*;

/// Writes a temporary `--mcp-config` JSON file pointing Claude Code at the
/// daemon's loopback `/mcp` endpoint with the session's Bearer token. The file is
/// created owner-only (`0o600`) atomically inside an owner-only (`0o700`) directory.
pub fn write_session_mcp_config(
    runtime_dir: &std::path::Path,
    session_id: Uuid,
    process_token: Uuid,
    mcp_url: &str,
    bearer_token: &str,
) -> std::io::Result<std::path::PathBuf> {
    hespa_engine::secure_file::create_private_dir_all(runtime_dir)?;
    // One file per engine process: a replacement process of the same session never
    // shares (or loses) the file of the process it replaces.
    let path = runtime_dir.join(format!("mcp-{session_id}-{process_token}.json"));
    let cfg = json!({
        "mcpServers": {
            "hespa": {
                "type": "http",
                "url": mcp_url,
                "headers": {
                    "Authorization": format!("Bearer {bearer_token}")
                }
            }
        }
    });
    let serialized = serde_json::to_string_pretty(&cfg).map_err(std::io::Error::other)?;
    // Created 0o600 before the token is written, then renamed into place.
    hespa_engine::secure_file::write_private_file_atomic(&path, serialized.as_bytes())?;
    Ok(path)
}

/// Deletes the session MCP config files (`mcp-*.json`) in `runtime_dir` that are not in
/// `live`. Only regular files are touched; errors are ignored. Returns how many were
/// removed.
pub fn remove_stale_session_mcp_configs(
    runtime_dir: &std::path::Path,
    live: &std::collections::HashSet<std::path::PathBuf>,
) -> usize {
    let Ok(entries) = std::fs::read_dir(runtime_dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("mcp-")
                && name.ends_with(".json")
                && entry.file_type().is_ok_and(|t| t.is_file())
                && !live.contains(&entry.path())
        })
        .filter(|entry| std::fs::remove_file(entry.path()).is_ok())
        .count()
}
