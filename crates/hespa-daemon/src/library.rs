//! Safe cross-engine workspace materializer and portable `agentskills.io` loader
//! for centrally managed Skills and MCP servers.
//!
//! Safety guarantees:
//! - Managed skills are written to engine-native skill directories with a leading
//!   `<!-- hespa:managed -->` marker:
//!   - Claude Code: `<workspace>/.claude/skills/<slug>/SKILL.md`
//!   - Codex CLI: `<workspace>/.agents/skills/<slug>/SKILL.md`
//!   - Gemini CLI: `<workspace>/.gemini/skills/<slug>/SKILL.md`
//!   - Antigravity CLI: `<workspace>/.agents/skills/<slug>/SKILL.md`
//! - Existing skill files without `<!-- hespa:managed -->` are NEVER overwritten or deleted.
//! - Skills that are `archived` or fail live `requires.{bins,env,os}` eligibility checks
//!   are skipped during sync (and previously managed copies are cleaned up).
//! - Managed MCP servers are merged into `<workspace>/.mcp.json` under `"mcpServers"`
//!   and tracked in `<workspace>/.claude/.hespa-managed-mcps.json`.
//!   User-authored `.mcp.json` server entries are NEVER overwritten or deleted.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hespa_proto::{EngineKind, LibraryItem, LibraryItemKind, LibraryItemMeta};
use serde_json::{Map, Value};
use tokio::process::Command;
use tokio::time::timeout;
use tracing::warn;
use uuid::Uuid;

/// Marker placed on the first line of every Hespa-managed `SKILL.md`.
pub const MANAGED_SKILL_MARKER: &str = "<!-- hespa:managed -->";

const MANAGED_MCPS_TRACKER: &str = ".hespa-managed-mcps.json";
const MAX_REMOTE_SKILL_BYTES: usize = 512 * 1024;
const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(45);
const RAW_SKILL_TIMEOUT: Duration = Duration::from_secs(30);

/// Parsed `agentskills.io` YAML frontmatter metadata from a `SKILL.md` document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub requires_bins: Vec<String>,
    pub requires_env: Vec<String>,
    pub requires_os: Vec<String>,
}

/// Fetched remote skill payload ready to persist into `library_items` + `library_item_meta`.
#[derive(Debug, Clone)]
pub struct FetchedSkill {
    pub name: String,
    pub description: String,
    pub content: String,
    pub source_url: String,
    pub resolved_sha: Option<String>,
    pub frontmatter: SkillFrontmatter,
}

/// Returns the native skills directory for a given engine inside `workspace`.
pub fn skill_root_for_engine(workspace: &Path, engine: EngineKind) -> PathBuf {
    match engine {
        EngineKind::ClaudeCode => workspace.join(".claude").join("skills"),
        EngineKind::Codex | EngineKind::Antigravity | EngineKind::Acp => {
            workspace.join(".agents").join("skills")
        }
        EngineKind::Gemini => workspace.join(".gemini").join("skills"),
    }
}

/// Synchronizes assigned library items (Skills + MCP servers) into `workspace`
/// for Claude Code without clobbering any user-authored files or `.mcp.json` entries.
pub fn sync_bot_library(workspace: &Path, items: &[LibraryItem]) -> io::Result<()> {
    sync_bot_library_for_engine(workspace, EngineKind::ClaudeCode, items, &HashMap::new())
}

/// Synchronizes assigned library items into `workspace` for `engine`, respecting
/// `archived` curation flags and live `requires.{bins,env,os}` eligibility gating.
pub fn sync_bot_library_for_engine(
    workspace: &Path,
    engine: EngineKind,
    items: &[LibraryItem],
    meta_map: &HashMap<Uuid, LibraryItemMeta>,
) -> io::Result<()> {
    let skills: Vec<&LibraryItem> = items
        .iter()
        .filter(|item| {
            if item.kind != LibraryItemKind::Skill {
                return false;
            }
            let meta = resolve_live_meta(item, meta_map.get(&item.id));
            !meta.archived && meta.eligible
        })
        .collect();
    let mcps: Vec<&LibraryItem> = items
        .iter()
        .filter(|item| {
            if item.kind != LibraryItemKind::Mcp {
                return false;
            }
            let archived = meta_map.get(&item.id).is_some_and(|m| m.archived);
            !archived
        })
        .collect();

    let skills_root = skill_root_for_engine(workspace, engine);
    sync_skills_in_root(&skills_root, &skills)?;
    sync_mcps(workspace, &mcps)?;
    Ok(())
}

/// The assigned, non-archived MCP library items, name → entry in the `.mcp.json` entry
/// format, for engines that take MCP servers through their own config surface instead
/// of the workspace `.mcp.json` (Codex). Items with an empty name or content that is not
/// a JSON object are skipped.
pub fn library_mcp_servers(
    items: &[LibraryItem],
    meta_map: &HashMap<Uuid, LibraryItemMeta>,
) -> BTreeMap<String, Value> {
    let mut servers: BTreeMap<String, Value> = BTreeMap::new();
    for item in items {
        if item.kind != LibraryItemKind::Mcp || meta_map.get(&item.id).is_some_and(|m| m.archived) {
            continue;
        }
        let name = item.name.trim();
        if name.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&item.content) {
            Ok(entry @ Value::Object(_)) => {
                servers.insert(name.to_owned(), expand_env_placeholders(&entry));
            }
            _ => warn!(server = %name, "skipping MCP library item with invalid JSON"),
        }
    }
    servers
}

/// Evaluates the built-in catalog and onboarding gallery against this host's `PATH` and
/// environment, marking catalog recipes already present in `items` as installed.
pub fn catalog_snapshot(
    items: &[LibraryItem],
) -> (
    Vec<hespa_proto::CatalogEntry>,
    Vec<hespa_proto::GalleryEntry>,
) {
    let names: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
    let has_env = |var: &str| std::env::var(var).is_ok_and(|v| !v.trim().is_empty());
    let entries = hespa_proto::builtin_catalog()
        .into_iter()
        .map(|r| hespa_proto::evaluate_catalog_recipe(r, &binary_in_path, &has_env, &names))
        .collect();
    let gallery = hespa_proto::builtin_gallery()
        .into_iter()
        .map(|r| hespa_proto::evaluate_gallery_recipe(r, &binary_in_path))
        .collect();
    (entries, gallery)
}

/// Expands `${VAR}` placeholders in every string of an MCP server entry from the daemon
/// environment. Unset variables are left as written. Used for engines that receive MCP
/// servers through their own config surface (Codex) and do not expand placeholders.
pub fn expand_env_placeholders(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(expand_env_in_str(s)),
        Value::Array(list) => Value::Array(list.iter().map(expand_env_placeholders).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), expand_env_placeholders(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn expand_env_in_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        match std::env::var(name) {
            Ok(val) if valid => out.push_str(&val),
            _ => out.push_str(&rest[start..start + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Builds a default `LibraryItemMeta` from `item`'s YAML frontmatter and evaluates live eligibility.
pub fn default_meta_for_item(item: &LibraryItem) -> LibraryItemMeta {
    let fm = if item.kind == LibraryItemKind::Skill {
        parse_skill_frontmatter(&item.content)
    } else {
        SkillFrontmatter::default()
    };
    let mut meta = LibraryItemMeta {
        item_id: item.id,
        source_url: None,
        pinned_sha: None,
        requires_bins: fm.requires_bins,
        requires_env: fm.requires_env,
        requires_os: fm.requires_os,
        pinned: false,
        archived: false,
        use_count: 0,
        last_used_at: None,
        eligible: true,
        missing_requirements: Vec::new(),
    };
    evaluate_skill_eligibility(&mut meta);
    meta
}

/// Merges stored `LibraryItemMeta` with freshly parsed frontmatter (when stored requires are empty)
/// and recomputes live `eligible` and `missing_requirements`.
pub fn resolve_live_meta(item: &LibraryItem, stored: Option<&LibraryItemMeta>) -> LibraryItemMeta {
    let mut meta = match stored {
        Some(existing) => existing.clone(),
        None => default_meta_for_item(item),
    };
    if item.kind == LibraryItemKind::Skill
        && meta.requires_bins.is_empty()
        && meta.requires_env.is_empty()
        && meta.requires_os.is_empty()
    {
        let fm = parse_skill_frontmatter(&item.content);
        meta.requires_bins = fm.requires_bins;
        meta.requires_env = fm.requires_env;
        meta.requires_os = fm.requires_os;
    }
    evaluate_skill_eligibility(&mut meta);
    meta
}

/// Parses optional `--- ... ---` YAML frontmatter from a `SKILL.md` file (tolerant of a leading
/// `<!-- hespa:managed -->` marker), extracting `name`, `description`, and `requires.{bins,env,os}`.
pub fn parse_skill_frontmatter(content: &str) -> SkillFrontmatter {
    let mut lines = content.lines().peekable();
    // Skip leading blank lines or Hespa managed marker.
    while let Some(line) = lines.peek() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == MANAGED_SKILL_MARKER {
            lines.next();
        } else {
            break;
        }
    }

    let Some(first) = lines.next() else {
        return SkillFrontmatter::default();
    };
    if first.trim() != "---" {
        return SkillFrontmatter::default();
    }

    let mut fm_lines = Vec::new();
    let mut closed = false;
    for line in lines {
        if line.trim() == "---" || line.trim() == "..." {
            closed = true;
            break;
        }
        fm_lines.push(line);
    }
    if !closed {
        return SkillFrontmatter::default();
    }

    let mut out = SkillFrontmatter::default();
    let mut in_requires_indent: Option<usize> = None;
    let mut active_list: Option<(&'static str, usize)> = None;

    for raw_line in fm_lines {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.len().saturating_sub(raw_line.trim_start().len());

        // Top-level scalar fields (`name:`, `description:`).
        if indent == 0 {
            in_requires_indent = None;
            active_list = None;
            if let Some(val) = trimmed.strip_prefix("name:") {
                let clean = unquote_yaml(val);
                if !clean.is_empty() {
                    out.name = Some(clean);
                }
                continue;
            }
            if let Some(val) = trimmed.strip_prefix("description:") {
                let clean = unquote_yaml(val);
                if !clean.is_empty() {
                    out.description = Some(clean);
                }
                continue;
            }
        }

        // Detect `requires:` at top-level or nested under `metadata:`.
        if trimmed == "requires:" || trimmed.starts_with("requires:") {
            in_requires_indent = Some(indent);
            active_list = None;
            continue;
        }

        // If indentation dropped back to or below `requires:`, leave the `requires:` block.
        if let Some(req_indent) = in_requires_indent
            && indent <= req_indent
        {
            in_requires_indent = None;
            active_list = None;
        }

        if let Some(req_indent) = in_requires_indent
            && indent > req_indent
        {
            // Check `- item` list entry under active `bins`/`env`/`os`.
            if let Some((kind, key_indent)) = active_list
                && indent >= key_indent
                && let Some(item_raw) = trimmed.strip_prefix('-')
            {
                let clean = unquote_yaml(item_raw);
                if !clean.is_empty() {
                    push_requirement(&mut out, kind, clean);
                }
                continue;
            }

            if let Some((key, rest)) = trimmed.split_once(':') {
                let key_clean = key.trim();
                let target = match key_clean {
                    "bins" => Some("bins"),
                    "env" => Some("env"),
                    "os" => Some("os"),
                    _ => None,
                };
                if let Some(kind) = target {
                    let rest_trimmed = rest.trim();
                    if rest_trimmed.is_empty() {
                        active_list = Some((kind, indent));
                    } else {
                        active_list = None;
                        for entry in parse_inline_yaml_list(rest_trimmed) {
                            push_requirement(&mut out, kind, entry);
                        }
                    }
                    continue;
                }
            }
        }
    }

    out
}

fn push_requirement(out: &mut SkillFrontmatter, kind: &str, value: String) {
    let target = match kind {
        "bins" => &mut out.requires_bins,
        "env" => &mut out.requires_env,
        "os" => &mut out.requires_os,
        _ => return,
    };
    if !target.iter().any(|existing| existing == &value) {
        target.push(value);
    }
}

fn unquote_yaml(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return trimmed[1..trimmed.len() - 1].trim().to_owned();
    }
    trimmed.to_owned()
}

fn parse_inline_yaml_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    inner
        .split(',')
        .map(unquote_yaml)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Evaluates `requires_os`, `requires_bins`, and `requires_env` against the live host
/// environment, populating `meta.eligible` and `meta.missing_requirements`.
pub fn evaluate_skill_eligibility(meta: &mut LibraryItemMeta) {
    let mut missing = Vec::new();

    if !meta.requires_os.is_empty() {
        let host_os = std::env::consts::OS;
        let os_ok = meta.requires_os.iter().any(|req| os_matches(req, host_os));
        if !os_ok {
            missing.push(format!("os:{}", meta.requires_os.join("|")));
        }
    }

    for bin in &meta.requires_bins {
        let clean = bin.trim();
        if !clean.is_empty() && !binary_in_path(clean) {
            missing.push(format!("bin:{clean}"));
        }
    }

    for env_var in &meta.requires_env {
        let clean = env_var.trim();
        if !clean.is_empty()
            && std::env::var(clean)
                .map(|v| v.trim().is_empty())
                .unwrap_or(true)
        {
            missing.push(format!("env:{clean}"));
        }
    }

    meta.eligible = missing.is_empty();
    meta.missing_requirements = missing;
}

fn os_matches(requested: &str, host_os: &str) -> bool {
    let norm = requested.trim().to_ascii_lowercase();
    match host_os {
        "macos" => matches!(norm.as_str(), "macos" | "darwin" | "osx"),
        "linux" => norm == "linux",
        "windows" => matches!(norm.as_str(), "windows" | "win32" | "win"),
        other => norm == other,
    }
}

fn binary_in_path(bin: &str) -> bool {
    let candidate = Path::new(bin);
    if candidate.is_absolute() {
        return candidate.is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let full = dir.join(bin);
        if full.is_file() {
            return true;
        }
    }
    false
}

/// Validates a remote skill source URL against SSRF rules:
/// - Must use `https://` and must not embed credentials
/// - Rejects `localhost`, `*.local`, `*.internal` and metadata host names
/// - Rejects non-public IP literals (loopback, RFC 1918, link-local/IMDS, CGNAT, …)
///
/// Host names are additionally resolved, validated and pinned at fetch time.
pub fn validate_skill_source_url(raw_url: &str) -> Result<reqwest::Url, String> {
    let trimmed = raw_url.trim();
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|err| format!("invalid skill source URL `{trimmed}`: {err}"))?;
    if parsed.scheme() != "https" {
        return Err("skill source URL must use `https://`".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("skill source URL must not embed credentials".to_owned());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "skill source URL is missing a hostname".to_owned())?;
    crate::net_guard::check_host_name(host)?;
    if let Ok(ip) = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        && crate::net_guard::is_blocked_ip(ip)
    {
        return Err(format!("blocked private/loopback IP address `{ip}`"));
    }
    Ok(parsed)
}

/// Normalizes an optional supply-chain pin. Pins must be complete: a full 64-hex
/// SHA-256 content digest for raw `SKILL.md` URLs, or a full 40-hex (SHA-1) or
/// 64-hex (SHA-256 object format) commit id for Git repositories. Abbreviated
/// prefixes are rejected because they can be brute-forced into a collision.
fn normalize_skill_pin(
    pinned_sha: Option<&str>,
    is_raw_markdown: bool,
) -> Result<Option<String>, String> {
    let Some(pin) = pinned_sha
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
    else {
        return Ok(None);
    };
    let is_hex = pin.bytes().all(|b| b.is_ascii_hexdigit());
    let valid_len = if is_raw_markdown {
        pin.len() == 64
    } else {
        pin.len() == 40 || pin.len() == 64
    };
    if !is_hex || !valid_len {
        return Err(if is_raw_markdown {
            format!(
                "pinned_sha `{pin}` must be the full 64-character hexadecimal SHA-256 of the file"
            )
        } else {
            format!("pinned_sha `{pin}` must be the full 40-character hexadecimal commit id")
        });
    }
    Ok(Some(pin))
}

/// Fetches a `SKILL.md` from a raw HTTPS URL or HTTPS Git repository with SSRF
/// validation (DNS pinning, no unvalidated redirects) and optional full-length pin
/// verification (content SHA-256 for raw HTTPS files, commit id for Git repos).
pub async fn fetch_remote_skill(
    source_url: &str,
    pinned_sha: Option<&str>,
) -> Result<FetchedSkill, String> {
    let url = validate_skill_source_url(source_url)?;

    let path_lower = url.path().to_ascii_lowercase();
    let is_raw_markdown = path_lower.ends_with(".md") || path_lower.ends_with(".markdown");
    let clean_sha = normalize_skill_pin(pinned_sha, is_raw_markdown)?;

    let (content, resolved_sha) = if is_raw_markdown {
        fetch_raw_skill_https(&url, clean_sha.as_deref()).await?
    } else {
        fetch_skill_from_git_repo(&url, clean_sha.as_deref()).await?
    };

    let fm = parse_skill_frontmatter(&content);
    let derived_name = fm
        .name
        .clone()
        .unwrap_or_else(|| derive_skill_name_from_url(&url));
    let description = fm
        .description
        .clone()
        .unwrap_or_else(|| format!("Imported from {}", url.as_str()));

    Ok(FetchedSkill {
        name: derived_name,
        description,
        content,
        source_url: url.to_string(),
        resolved_sha,
        frontmatter: fm,
    })
}

async fn fetch_raw_skill_https(
    url: &reqwest::Url,
    pinned_sha: Option<&str>,
) -> Result<(String, Option<String>), String> {
    let opts = crate::net_guard::GuardOptions::new(&["https"], RAW_SKILL_TIMEOUT);
    let (resp, final_url) = crate::net_guard::guarded_get(url.as_str(), opts).await?;
    if !resp.status().is_success() {
        return Err(format!(
            "skill download from `{final_url}` failed with HTTP {}",
            resp.status()
        ));
    }
    let bytes = crate::net_guard::read_bounded(
        resp,
        MAX_REMOTE_SKILL_BYTES,
        RAW_SKILL_TIMEOUT,
        "downloaded SKILL.md",
    )
    .await?;
    if bytes.is_empty() {
        return Err("downloaded SKILL.md is empty".to_owned());
    }

    let digest = sha256_hex(&bytes);
    if let Some(expected) = pinned_sha
        && digest != expected
    {
        return Err(format!(
            "SHA-256 mismatch for `{url}`: expected `{expected}`, got `{digest}`"
        ));
    }

    let text = String::from_utf8(bytes)
        .map_err(|_| "downloaded SKILL.md is not valid UTF-8".to_owned())?;
    Ok((text, Some(digest)))
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Minimum Git version supporting `http.curloptResolve`, which pins clone traffic
/// to the pre-validated addresses.
const MIN_GIT_FOR_PINNED_CLONE: (u32, u32) = (2, 37);

fn parse_git_version(output: &str) -> Option<(u32, u32)> {
    let version = output.trim().strip_prefix("git version ")?;
    let mut parts = version.split(|c: char| !c.is_ascii_digit());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Network policy for daemon-side Git fetches of remote skills.
struct GitNetPolicy {
    /// `-c` overrides applied to every clone/fetch.
    config: Vec<String>,
    /// `[network] fetch_via_proxy`: keep the operator's proxy settings.
    via_proxy: bool,
}

/// Builds the `-c` overrides that forbid redirects and non-HTTPS transports and,
/// unless `via_proxy` is set, pin a clone/fetch of `url` to `addrs` and disable proxies.
fn pinned_git_config(
    url: &reqwest::Url,
    addrs: &[std::net::SocketAddr],
    via_proxy: bool,
) -> GitNetPolicy {
    let mut cfg = vec![
        "http.followRedirects=false".to_owned(),
        "protocol.allow=never".to_owned(),
        "protocol.https.allow=always".to_owned(),
        "credential.helper=".to_owned(),
        "submodule.recurse=false".to_owned(),
    ];
    if via_proxy {
        return GitNetPolicy {
            config: cfg,
            via_proxy,
        };
    }
    cfg.push("http.proxy=".to_owned());
    if let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default())
        && host.parse::<IpAddr>().is_err()
        && !host.starts_with('[')
    {
        let ips = addrs
            .iter()
            .map(|a| match a.ip() {
                IpAddr::V4(v4) => v4.to_string(),
                IpAddr::V6(v6) => format!("[{v6}]"),
            })
            .collect::<Vec<_>>()
            .join(",");
        cfg.push(format!("http.curloptResolve={host}:{port}:{ips}"));
    }
    GitNetPolicy {
        config: cfg,
        via_proxy,
    }
}

fn pinned_git(dir: &Path, policy: &GitNetPolicy) -> Command {
    let mut cmd = crate::git_cmd::hardened_git(dir);
    for kv in &policy.config {
        cmd.arg("-c").arg(kv);
    }
    if policy.via_proxy {
        return cmd;
    }
    for var in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "GIT_PROXY_COMMAND",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

async fn fetch_skill_from_git_repo(
    url: &reqwest::Url,
    pinned_sha: Option<&str>,
) -> Result<(String, Option<String>), String> {
    let repo_url = url.as_str();
    let via_proxy = crate::net_guard::fetch_via_proxy();
    let version_out = Command::new("git")
        .arg("--version")
        .output()
        .await
        .map_err(|err| format!("`git` is required to install skills from a repository: {err}"))?;
    let version_text = String::from_utf8_lossy(&version_out.stdout);
    match parse_git_version(&version_text) {
        Some(v) if v >= MIN_GIT_FOR_PINNED_CLONE => {}
        // Proxied clones are not pinned, so `http.curloptResolve` is not needed.
        Some(_) if via_proxy => {}
        _ => {
            return Err(format!(
                "installing skills from a Git repository requires git >= {}.{} (found `{}`); \
                 use a raw https:// SKILL.md URL instead",
                MIN_GIT_FOR_PINNED_CLONE.0,
                MIN_GIT_FOR_PINNED_CLONE.1,
                version_text.trim()
            ));
        }
    }

    // Resolve once, validate every address, then pin git's libcurl to them. With
    // `fetch_via_proxy` the proxy resolves the host, so only the target is validated.
    let addrs = if via_proxy {
        crate::net_guard::validate_proxied_target(url, &["https"]).await?;
        Vec::new()
    } else {
        crate::net_guard::resolve_public_addrs(url, &["https"]).await?
    };
    let pin_cfg = pinned_git_config(url, &addrs, via_proxy);

    let tmp_root = std::env::temp_dir().join(format!("hespa-skill-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&tmp_root)
        .map_err(|err| format!("failed creating temp directory for skill clone: {err}"))?;
    let _guard = TempDirGuard(tmp_root.clone());
    let clone_dir = tmp_root.join("repo");
    let clone_str = clone_dir.to_string_lossy().into_owned();

    let mut clone_cmd = pinned_git(&tmp_root, &pin_cfg);
    clone_cmd
        .arg("clone")
        .arg("--depth")
        .arg("1")
        .arg("--no-tags")
        .arg("--no-recurse-submodules")
        .arg("--")
        .arg(repo_url)
        .arg(&clone_str);

    let out = timeout(GIT_CLONE_TIMEOUT, clone_cmd.output())
        .await
        .map_err(|_| format!("git clone timed out for `{repo_url}`"))?
        .map_err(|err| format!("failed spawning git for `{repo_url}`: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(format!("git clone failed for `{repo_url}`: {stderr}"));
    }

    if let Some(sha) = pinned_sha {
        let fetch_out = timeout(
            GIT_CLONE_TIMEOUT,
            pinned_git(&clone_dir, &pin_cfg)
                .args(["fetch", "--depth", "1", "--no-tags", "origin", sha])
                .output(),
        )
        .await
        .map_err(|_| format!("git fetch timed out for pinned commit `{sha}`"))?
        .map_err(|err| format!("failed running git fetch: {err}"))?;

        if fetch_out.status.success() {
            let co_out = timeout(
                GIT_CLONE_TIMEOUT,
                pinned_git(&clone_dir, &pin_cfg)
                    .args(["checkout", "--detach", "FETCH_HEAD"])
                    .output(),
            )
            .await
            .map_err(|_| "git checkout timed out".to_owned())?
            .map_err(|err| format!("failed running git checkout: {err}"))?;
            if !co_out.status.success() {
                let stderr = String::from_utf8_lossy(&co_out.stderr).trim().to_owned();
                return Err(format!("git checkout `{sha}` failed: {stderr}"));
            }
        }
    }

    let head_out = pinned_git(&clone_dir, &pin_cfg)
        .args(["rev-parse", "HEAD"])
        .output()
        .await
        .map_err(|err| format!("failed reading git HEAD: {err}"))?;
    let head_sha = String::from_utf8_lossy(&head_out.stdout)
        .trim()
        .to_ascii_lowercase();

    if let Some(expected) = pinned_sha
        && head_sha != expected
    {
        return Err(format!(
            "git commit mismatch for `{repo_url}`: expected `{expected}`, got `{head_sha}`"
        ));
    }

    let skill_path = find_skill_md_in_dir(&clone_dir)
        .ok_or_else(|| format!("no `SKILL.md` found in repository `{repo_url}`"))?;
    // Never follow a symlinked SKILL.md out of the clone (e.g. to `~/.ssh/...`).
    let meta = fs::symlink_metadata(&skill_path)
        .map_err(|err| format!("failed reading SKILL.md metadata: {err}"))?;
    if !meta.file_type().is_file() {
        return Err("repository SKILL.md must be a regular file, not a symlink".to_owned());
    }
    if usize::try_from(meta.len()).unwrap_or(usize::MAX) > MAX_REMOTE_SKILL_BYTES {
        return Err(format!(
            "repository SKILL.md exceeds {} KiB safety limit",
            MAX_REMOTE_SKILL_BYTES / 1024
        ));
    }
    let content =
        fs::read_to_string(&skill_path).map_err(|err| format!("failed reading SKILL.md: {err}"))?;
    if content.trim().is_empty() {
        return Err("repository SKILL.md is empty".to_owned());
    }

    let resolved = if head_sha.is_empty() {
        None
    } else {
        Some(head_sha)
    };
    Ok((content, resolved))
}

/// Locates `SKILL.md` at the clone root or one directory below it. Symlinks are
/// never followed, so a repository cannot point the daemon at files outside the clone.
fn find_skill_md_in_dir(root: &Path) -> Option<PathBuf> {
    let is_regular_file = |p: &Path| {
        fs::symlink_metadata(p)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false)
    };
    let direct = root.join("SKILL.md");
    if is_regular_file(&direct) {
        return Some(direct);
    }
    let Ok(entries) = fs::read_dir(root) else {
        return None;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let is_real_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let p = entry.path();
        if is_real_dir && p.file_name().and_then(|n| n.to_str()) != Some(".git") {
            subdirs.push(p);
        }
    }
    subdirs.sort();
    subdirs
        .into_iter()
        .map(|dir| dir.join("SKILL.md"))
        .find(|candidate| is_regular_file(candidate))
}

fn derive_skill_name_from_url(url: &reqwest::Url) -> String {
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|seg| !seg.is_empty()).collect())
        .unwrap_or_default();
    for seg in segments.iter().rev() {
        let lower = seg.to_ascii_lowercase();
        if lower == "skill.md" || lower == "readme.md" {
            continue;
        }
        let cleaned = seg
            .trim_end_matches(".git")
            .trim_end_matches(".md")
            .trim_end_matches(".markdown");
        if !cleaned.is_empty() {
            return cleaned.to_owned();
        }
    }
    "imported-skill".to_owned()
}

/// Pure-Rust FIPS 180-4 SHA-256 hex digest (zero external crate dependencies).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().enumerate().take(16) {
            let base = i * 4;
            *slot = u32::from_be_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

/// Converts a library item name into a safe single-component directory slug.
pub fn skill_slug(name: &str, fallback_id: Uuid) -> String {
    let mut slug = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        let simple = fallback_id.simple().to_string();
        let short = simple.get(..8).unwrap_or(&simple);
        format!("skill-{short}")
    } else {
        slug
    }
}

fn is_managed_skill_content(content: &str) -> bool {
    content
        .lines()
        .next()
        .is_some_and(|line| line.trim() == MANAGED_SKILL_MARKER)
}

/// Whether `content` opens (after blank lines and the managed marker) with a closed
/// `--- ... ---` YAML frontmatter block.
fn has_skill_frontmatter(content: &str) -> bool {
    let mut lines = content
        .lines()
        .map(str::trim)
        .skip_while(|l| l.is_empty() || *l == MANAGED_SKILL_MARKER);
    if lines.next() != Some("---") {
        return false;
    }
    lines.any(|l| l == "---" || l == "...")
}

/// Double-quoted YAML scalar on a single line.
fn yaml_quoted(value: &str) -> String {
    let single_line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let escaped = single_line.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Description for synthesized frontmatter: the library item's description, else the
/// first prose line (or heading) of the skill body, else a generic label.
fn skill_description(item: &LibraryItem, body: &str) -> String {
    let desc = item.description.trim();
    if !desc.is_empty() {
        return desc.to_owned();
    }
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != MANAGED_SKILL_MARKER)
        .collect();
    lines
        .iter()
        .find(|l| !l.starts_with('#'))
        .or_else(|| lines.first())
        .map(|l| l.trim_start_matches('#').trim().to_owned())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| format!("Hespa library skill {}", item.name.trim()))
}

/// Renders the managed `SKILL.md`: the managed marker on line 1 and, when the stored
/// skill has none, `agentskills.io` frontmatter (`name` = directory slug, `description`)
/// so every engine (Antigravity skips skills without it) can discover the skill.
fn format_managed_skill(item: &LibraryItem, slug: &str) -> String {
    let content = item.content.as_str();
    let body = if is_managed_skill_content(content) {
        content
            .split_once('\n')
            .map(|(_, rest)| rest)
            .unwrap_or_default()
    } else {
        content
    };
    if has_skill_frontmatter(body) {
        return format!("{MANAGED_SKILL_MARKER}\n{body}");
    }
    let description = skill_description(item, body);
    format!(
        "{MANAGED_SKILL_MARKER}\n---\nname: {slug}\ndescription: {}\n---\n{body}",
        yaml_quoted(&description)
    )
}

fn sync_skills_in_root(skills_root: &Path, skills: &[&LibraryItem]) -> io::Result<()> {
    let mut desired_slugs: HashSet<String> = HashSet::with_capacity(skills.len());

    for item in skills {
        let slug = skill_slug(&item.name, item.id);
        desired_slugs.insert(slug.clone());

        let skill_dir = skills_root.join(&slug);
        let skill_path = skill_dir.join("SKILL.md");

        if skill_path.exists() {
            let existing = fs::read_to_string(&skill_path)?;
            if !is_managed_skill_content(&existing) {
                warn!(
                    path = %skill_path.display(),
                    skill = %item.name,
                    "refusing to overwrite user-authored SKILL.md without managed marker"
                );
                continue;
            }
        } else {
            fs::create_dir_all(&skill_dir)?;
        }

        let managed_body = format_managed_skill(item, &slug);
        fs::write(&skill_path, managed_body)?;
    }

    // Remove previously managed skills that are no longer assigned, archived, or ineligible.
    if skills_root.is_dir() {
        for entry in fs::read_dir(skills_root)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if desired_slugs.contains(dir_name) {
                continue;
            }
            let skill_path = path.join("SKILL.md");
            if !skill_path.is_file() {
                continue;
            }
            let Ok(existing) = fs::read_to_string(&skill_path) else {
                continue;
            };
            if is_managed_skill_content(&existing) {
                fs::remove_file(&skill_path)?;
                // Only remove the directory if it is now empty so user files are never deleted.
                let _ = fs::remove_dir(&path);
            }
        }
    }

    Ok(())
}

fn sync_mcps(workspace: &Path, mcps: &[&LibraryItem]) -> io::Result<()> {
    let claude_dir = workspace.join(".claude");
    let tracker_path = claude_dir.join(MANAGED_MCPS_TRACKER);
    let mcp_json_path = workspace.join(".mcp.json");

    let prev_managed: HashSet<String> = if tracker_path.is_file() {
        let raw = fs::read_to_string(&tracker_path)?;
        serde_json::from_str::<Vec<String>>(&raw)
            .unwrap_or_default()
            .into_iter()
            .collect()
    } else {
        HashSet::new()
    };

    // Fast no-op when there are no assigned MCPs and nothing was previously managed.
    if mcps.is_empty() && prev_managed.is_empty() {
        return Ok(());
    }

    // Parse desired MCP server definitions up front so invalid JSON fails before touching disk.
    let mut desired: BTreeMap<String, Value> = BTreeMap::new();
    for item in mcps {
        let name = item.name.trim();
        if name.is_empty() {
            continue;
        }
        let parsed: Value = serde_json::from_str(&item.content).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid JSON for MCP library item `{name}`: {err}"),
            )
        })?;
        if !parsed.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("MCP library item `{name}` must be a JSON object"),
            ));
        }
        desired.insert(name.to_owned(), parsed);
    }

    // Load existing .mcp.json if present; never clobber malformed user files.
    let mut root_obj: Map<String, Value> = if mcp_json_path.is_file() {
        let raw = fs::read_to_string(&mcp_json_path)?;
        let val: Value = serde_json::from_str(&raw).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("existing .mcp.json is not valid JSON: {err}"),
            )
        })?;
        match val {
            Value::Object(map) => map,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "existing .mcp.json root must be a JSON object",
                ));
            }
        }
    } else {
        Map::new()
    };

    let mut servers_obj: Map<String, Value> = match root_obj.remove("mcpServers") {
        Some(Value::Object(map)) => map,
        None => Map::new(),
        Some(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "existing .mcp.json `mcpServers` field must be a JSON object",
            ));
        }
    };

    // Remove previously managed servers that are no longer assigned.
    for old_key in &prev_managed {
        if !desired.contains_key(old_key) {
            servers_obj.remove(old_key);
        }
    }

    // Merge desired servers, refusing to overwrite user-owned entries.
    let mut newly_managed: Vec<String> = Vec::new();
    for (name, config_val) in desired {
        if servers_obj.contains_key(&name) && !prev_managed.contains(&name) {
            warn!(
                server = %name,
                path = %mcp_json_path.display(),
                "refusing to overwrite user-authored MCP server entry in .mcp.json"
            );
            continue;
        }
        servers_obj.insert(name.clone(), config_val);
        newly_managed.push(name);
    }

    root_obj.insert("mcpServers".to_owned(), Value::Object(servers_obj));

    fs::create_dir_all(workspace)?;
    let mcp_pretty = serde_json::to_string_pretty(&Value::Object(root_obj))
        .map_err(|err| io::Error::other(err.to_string()))?;
    fs::write(&mcp_json_path, format!("{mcp_pretty}\n"))?;

    fs::create_dir_all(&claude_dir)?;
    let tracker_pretty = serde_json::to_string_pretty(&newly_managed)
        .map_err(|err| io::Error::other(err.to_string()))?;
    fs::write(&tracker_path, format!("{tracker_pretty}\n"))?;

    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use chrono::Utc;
    use uuid::Uuid;

    use super::*;

    fn make_skill(name: &str, content: &str) -> LibraryItem {
        LibraryItem {
            id: Uuid::new_v4(),
            kind: LibraryItemKind::Skill,
            name: name.to_owned(),
            description: String::new(),
            content: content.to_owned(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn managed_skill_keeps_existing_frontmatter_byte_for_byte() {
        let with_fm =
            "---\nname: rust-audit\ndescription: Audit Rust code\n---\n# Audit\nRun clippy.\n";
        let item = make_skill("Rust Audit", with_fm);
        assert_eq!(
            format_managed_skill(&item, "rust-audit"),
            format!("{MANAGED_SKILL_MARKER}\n{with_fm}")
        );
        // Already-managed content is not re-wrapped.
        let managed = make_skill("Rust Audit", &format!("{MANAGED_SKILL_MARKER}\n{with_fm}"));
        assert_eq!(
            format_managed_skill(&managed, "rust-audit"),
            format!("{MANAGED_SKILL_MARKER}\n{with_fm}")
        );
    }

    #[test]
    fn managed_skill_without_frontmatter_gets_agentskills_frontmatter() {
        let mut item = make_skill(
            "Check bot names first",
            "# Check bot names\nAlways call `bot_list` before \"bot_create\".\n",
        );
        let out = format_managed_skill(&item, "check-bot-names-first");
        assert_eq!(
            out,
            "<!-- hespa:managed -->\n---\nname: check-bot-names-first\ndescription: \"Always call `bot_list` before \\\"bot_create\\\".\"\n---\n# Check bot names\nAlways call `bot_list` before \"bot_create\".\n"
        );
        assert!(has_skill_frontmatter(&out));
        let fm = parse_skill_frontmatter(&out);
        assert_eq!(fm.name.as_deref(), Some("check-bot-names-first"));

        // The library description wins and multi-line text collapses to one line.
        item.description = "Verify\nbot names".to_owned();
        let out = format_managed_skill(&item, "check-bot-names-first");
        assert!(out.contains("\ndescription: \"Verify bot names\"\n---\n"));

        // Empty bodies still get a usable description.
        let empty = make_skill("Empty", "");
        assert!(
            format_managed_skill(&empty, "empty")
                .contains("description: \"Hespa library skill Empty\"")
        );
    }

    fn make_mcp(name: &str, content: &str) -> LibraryItem {
        LibraryItem {
            id: Uuid::new_v4(),
            kind: LibraryItemKind::Mcp,
            name: name.to_owned(),
            description: String::new(),
            content: content.to_owned(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn expand_env_placeholders_substitutes_set_vars_and_keeps_unset_ones() {
        let path = std::env::var("PATH").unwrap_or_default();
        let entry = serde_json::json!({
            "command": "tool",
            "args": ["--p=${PATH}", "${HESPA_TEST_SURELY_UNSET_VAR_42}", "${bad-name}", "${open"],
            "env": {"A": "${PATH}"},
            "n": 3
        });
        let out = expand_env_placeholders(&entry);
        assert_eq!(out["args"][0], format!("--p={path}"));
        assert_eq!(out["args"][1], "${HESPA_TEST_SURELY_UNSET_VAR_42}");
        assert_eq!(out["args"][2], "${bad-name}");
        assert_eq!(out["args"][3], "${open");
        assert_eq!(out["env"]["A"], path);
        assert_eq!(out["n"], 3);
    }

    #[test]
    fn catalog_snapshot_marks_installed_recipes() {
        let item = make_mcp("playwright", r#"{"command":"npx"}"#);
        let (entries, gallery) = catalog_snapshot(&[item]);
        let pw = entries
            .iter()
            .find(|e| e.recipe.id == "playwright")
            .expect("playwright entry");
        assert!(pw.installed);
        assert!(entries.iter().filter(|e| e.installed).count() == 1);
        assert!(gallery.iter().any(|g| g.recipe.id == "morning-briefing"));
    }

    #[test]
    fn library_mcp_servers_lists_assigned_non_archived_valid_entries_by_name() {
        let github = make_mcp("github", r#"{"command":"npx","args":["github-mcp"]}"#);
        let linear = make_mcp(
            "linear",
            r#"{"type":"http","url":"https://mcp.linear.app"}"#,
        );
        let archived = make_mcp("old", r#"{"command":"old-mcp"}"#);
        let broken = make_mcp("broken", "not json");
        let blank = make_mcp("  ", r#"{"command":"x"}"#);
        let skill = make_skill("review", "# Review");
        let mut meta = HashMap::new();
        let mut archived_meta = default_meta_for_item(&archived);
        archived_meta.archived = true;
        meta.insert(archived.id, archived_meta);

        let servers = library_mcp_servers(&[linear, skill, github, archived, broken, blank], &meta);
        let names: Vec<&str> = servers.keys().map(String::as_str).collect();
        assert_eq!(names, ["github", "linear"]);
        assert_eq!(servers["github"]["args"][0], "github-mcp");
        assert_eq!(servers["linear"]["url"], "https://mcp.linear.app");
    }

    #[test]
    fn sync_skills_writes_updates_removes_and_preserves_hand_edited() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();

        // Pre-seed a hand-edited skill with no managed marker.
        let user_skill_dir = ws.join(".claude").join("skills").join("custom-review");
        fs::create_dir_all(&user_skill_dir).unwrap();
        let user_skill_file = user_skill_dir.join("SKILL.md");
        fs::write(&user_skill_file, "# My hand-crafted skill\nDo not touch!").unwrap();

        // Sync both a colliding name ("Custom Review") and a fresh skill ("Rust Audit").
        let colliding = make_skill("Custom Review", "# Library version");
        let fresh = make_skill("Rust Audit", "# Rust audit checklist\nCheck clippy.");
        sync_bot_library(ws, &[colliding, fresh]).unwrap();

        // Hand-edited skill must remain completely untouched.
        assert_eq!(
            fs::read_to_string(&user_skill_file).unwrap(),
            "# My hand-crafted skill\nDo not touch!"
        );

        // Fresh skill must be written with the managed marker.
        let fresh_file = ws
            .join(".claude")
            .join("skills")
            .join("rust-audit")
            .join("SKILL.md");
        let fresh_text = fs::read_to_string(&fresh_file).unwrap();
        assert!(fresh_text.starts_with(MANAGED_SKILL_MARKER));
        assert!(fresh_text.contains("Rust audit checklist"));

        // Unassigning all skills removes the managed skill but preserves the user skill.
        sync_bot_library(ws, &[]).unwrap();
        assert!(!fresh_file.exists());
        assert!(user_skill_file.exists());
    }

    #[test]
    fn sync_skills_targets_all_four_engines_and_respects_gating_and_archive() {
        let tmp = tempfile::tempdir().unwrap();

        let eligible_skill = make_skill("Rust Audit", "# Check clippy.");
        let missing_bin_skill = make_skill(
            "Broken Tool",
            "---\nname: broken-tool\nrequires:\n  bins: [definitely_nonexistent_hespa_bin_xyz]\n---\n# Body",
        );
        let archived_skill = make_skill("Archived Skill", "# Archived");
        let mut archived_meta = default_meta_for_item(&archived_skill);
        archived_meta.archived = true;

        let mut meta_map = HashMap::new();
        meta_map.insert(archived_skill.id, archived_meta);

        let items = vec![eligible_skill, missing_bin_skill, archived_skill];

        for (engine, expected_dir) in [
            (EngineKind::ClaudeCode, ".claude/skills"),
            (EngineKind::Codex, ".agents/skills"),
            (EngineKind::Gemini, ".gemini/skills"),
            (EngineKind::Antigravity, ".agents/skills"),
        ] {
            let ws = tmp.path().join(engine.as_str());
            fs::create_dir_all(&ws).unwrap();
            sync_bot_library_for_engine(&ws, engine, &items, &meta_map).unwrap();
            assert!(
                ws.join(expected_dir).join("rust-audit/SKILL.md").is_file(),
                "expected rust-audit synced for {engine:?}"
            );
            assert!(
                !ws.join(expected_dir).join("broken-tool/SKILL.md").exists(),
                "ineligible skill must be skipped for {engine:?}"
            );
            assert!(
                !ws.join(expected_dir)
                    .join("archived-skill/SKILL.md")
                    .exists(),
                "archived skill must be skipped for {engine:?}"
            );
        }
    }

    #[test]
    fn frontmatter_parser_extracts_requires_bins_env_os() {
        let md = "\
<!-- hespa:managed -->
---
name: \"gh-triage\"
description: 'GitHub issue triage helper'
requires:
  bins: [gh, git]
  env:
    - GITHUB_TOKEN
    - HESPA_TEST_MISSING_ENV_999
  os: [macos, linux]
---
# Body
";
        let fm = parse_skill_frontmatter(md);
        assert_eq!(fm.name.as_deref(), Some("gh-triage"));
        assert_eq!(
            fm.description.as_deref(),
            Some("GitHub issue triage helper")
        );
        assert_eq!(fm.requires_bins, vec!["gh", "git"]);
        assert_eq!(
            fm.requires_env,
            vec!["GITHUB_TOKEN", "HESPA_TEST_MISSING_ENV_999"]
        );
        assert_eq!(fm.requires_os, vec!["macos", "linux"]);

        let item = make_skill("gh-triage", md);
        let meta = default_meta_for_item(&item);
        assert!(!meta.eligible);
        assert!(
            meta.missing_requirements
                .iter()
                .any(|m| m == "env:HESPA_TEST_MISSING_ENV_999")
        );
    }

    #[test]
    fn ssrf_validator_blocks_private_and_non_https_urls() {
        assert!(validate_skill_source_url("http://example.com/SKILL.md").is_err());
        assert!(validate_skill_source_url("https://localhost/SKILL.md").is_err());
        assert!(validate_skill_source_url("https://127.0.0.1/SKILL.md").is_err());
        assert!(validate_skill_source_url("https://169.254.169.254/latest/meta-data").is_err());
        assert!(validate_skill_source_url("https://10.0.0.5/SKILL.md").is_err());
        assert!(validate_skill_source_url("https://192.168.1.1/SKILL.md").is_err());
        assert!(validate_skill_source_url("https://user:pass@github.com/org/repo").is_err());
        assert!(
            validate_skill_source_url("https://raw.githubusercontent.com/org/repo/main/SKILL.md")
                .is_ok()
        );
    }

    #[test]
    fn skill_pins_must_be_full_length() {
        let sha256 = "a".repeat(64);
        let commit = "b".repeat(40);
        // Raw SKILL.md: only a full SHA-256 digest.
        assert_eq!(
            normalize_skill_pin(Some(&sha256.to_uppercase()), true).unwrap(),
            Some(sha256.clone())
        );
        assert!(normalize_skill_pin(Some("abc1234"), true).is_err());
        assert!(normalize_skill_pin(Some(&commit), true).is_err());
        assert!(normalize_skill_pin(Some(&"g".repeat(64)), true).is_err());
        // Git repository: full SHA-1 or SHA-256 commit id.
        assert_eq!(
            normalize_skill_pin(Some(&commit), false).unwrap(),
            Some(commit.clone())
        );
        assert!(normalize_skill_pin(Some(&sha256), false).is_ok());
        assert!(normalize_skill_pin(Some("deadbeef"), false).is_err());
        assert!(normalize_skill_pin(Some(&"c".repeat(39)), false).is_err());
        // No pin is fine.
        assert_eq!(normalize_skill_pin(None, true).unwrap(), None);
        assert_eq!(normalize_skill_pin(Some("  "), false).unwrap(), None);
    }

    #[test]
    fn ssrf_validator_blocks_cgnat_and_internal_hosts() {
        assert!(validate_skill_source_url("https://100.100.100.100/SKILL.md").is_err());
        assert!(validate_skill_source_url("https://metadata.google.internal/x").is_err());
        assert!(validate_skill_source_url("https://[::ffff:127.0.0.1]/SKILL.md").is_err());
    }

    #[test]
    fn git_version_gate_and_pinned_clone_config() {
        assert_eq!(parse_git_version("git version 2.54.0\n"), Some((2, 54)));
        assert_eq!(
            parse_git_version("git version 2.39.5 (Apple Git-154)"),
            Some((2, 39))
        );
        assert!(parse_git_version("git version 2.30.1").unwrap() < MIN_GIT_FOR_PINNED_CLONE);
        assert_eq!(parse_git_version("nonsense"), None);

        let url = reqwest::Url::parse("https://example.com/org/repo").unwrap();
        let addrs: Vec<std::net::SocketAddr> = vec![
            "93.184.216.34:443".parse().unwrap(),
            "[2606:2800:220:1:248:1893:25c8:1946]:443".parse().unwrap(),
        ];
        let cfg = pinned_git_config(&url, &addrs, false).config;
        assert!(cfg.contains(&"http.followRedirects=false".to_owned()));
        assert!(cfg.contains(&"protocol.allow=never".to_owned()));
        assert!(cfg.contains(&"http.proxy=".to_owned()));
        assert!(cfg.contains(
            &"http.curloptResolve=example.com:443:93.184.216.34,[2606:2800:220:1:248:1893:25c8:1946]"
                .to_owned()
        ));

        // Proxy opt-in: no pinning or proxy override, but redirects stay disabled.
        let proxied = pinned_git_config(&url, &[], true).config;
        assert!(proxied.contains(&"http.followRedirects=false".to_owned()));
        assert!(
            proxied
                .iter()
                .all(|kv| !kv.starts_with("http.curloptResolve"))
        );
        assert!(!proxied.contains(&"http.proxy=".to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn find_skill_md_never_follows_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("SKILL.md"), "secret").unwrap();
        let clone = tmp.path().join("clone");
        fs::create_dir_all(&clone).unwrap();
        std::os::unix::fs::symlink(outside.join("SKILL.md"), clone.join("SKILL.md")).unwrap();
        std::os::unix::fs::symlink(&outside, clone.join("linked-dir")).unwrap();
        assert_eq!(find_skill_md_in_dir(&clone), None);

        fs::create_dir_all(clone.join("real")).unwrap();
        fs::write(clone.join("real").join("SKILL.md"), "ok").unwrap();
        assert_eq!(
            find_skill_md_in_dir(&clone),
            Some(clone.join("real").join("SKILL.md"))
        );
    }

    #[test]
    fn sha256_matches_standard_test_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn sync_mcps_merges_and_preserves_user_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();

        // User already has a custom MCP server and a colliding server name in .mcp.json.
        fs::write(
            ws.join(".mcp.json"),
            r#"{
  "mcpServers": {
    "my-local-db": { "command": "pg-mcp" },
    "github": { "command": "my-custom-github-mcp" }
  }
}"#,
        )
        .unwrap();

        let github_lib = make_mcp("github", r#"{"command":"npx","args":["github-mcp"]}"#);
        let linear_lib = make_mcp(
            "linear",
            r#"{"type":"http","url":"https://mcp.linear.app"}"#,
        );
        sync_bot_library(ws, &[github_lib, linear_lib]).unwrap();

        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(ws.join(".mcp.json")).unwrap()).unwrap();
        // User entries must be untouched!
        assert_eq!(parsed["mcpServers"]["my-local-db"]["command"], "pg-mcp");
        assert_eq!(
            parsed["mcpServers"]["github"]["command"],
            "my-custom-github-mcp"
        );
        // Managed entry added cleanly.
        assert_eq!(
            parsed["mcpServers"]["linear"]["url"],
            "https://mcp.linear.app"
        );

        // Unassigning removes only Hespa-managed entries ("linear"), keeping both user entries.
        sync_bot_library(ws, &[]).unwrap();
        let after: Value =
            serde_json::from_str(&fs::read_to_string(ws.join(".mcp.json")).unwrap()).unwrap();
        assert!(after["mcpServers"].get("linear").is_none());
        assert_eq!(after["mcpServers"]["my-local-db"]["command"], "pg-mcp");
        assert_eq!(
            after["mcpServers"]["github"]["command"],
            "my-custom-github-mcp"
        );
    }
}
