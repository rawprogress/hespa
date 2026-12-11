//! Strict reading of Hespa's TOML configuration files.
//!
//! serde ignores keys it does not know, so a typo such as `[telegram] bot_tokn_env`
//! silently falls back to the default. This module deserializes `config.toml` and
//! `.hespa.toml` through [`serde_ignored`] to collect every ignored key, locates it in
//! the source (`file:line:col`) and suggests the closest known key from the type's JSON
//! Schema. Renamed keys keep working through serde aliases, so they are never reported.
//!
//! The daemon logs the issues at start and sends them to clients; `hespa config
//! validate` treats them as errors. Issues are also collected process-wide
//! ([`record_issues`] / [`current_issues`]) so `.hespa.toml` files read while the daemon
//! runs and unreadable stored bot settings show up in the clients too.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;

use hespa_proto::{CONFIG_VERSION, ConfigIssue, ConfigIssueKind, HespaConfig};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::Value;
use toml_edit::{ImDocument, Item, TableLike};

use crate::manifest::RepoManifest;

/// Issues by source (file path or label such as `bot:coder`), replaced per source.
static ISSUES: Mutex<BTreeMap<String, Vec<ConfigIssue>>> = Mutex::new(BTreeMap::new());

/// A key path segment as serde saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Key(String),
    Index(usize),
}

/// Result of reading one TOML file strictly.
#[derive(Debug)]
pub struct Checked<T> {
    /// The parsed value (unknown keys ignored, exactly as the lenient reader would).
    pub value: T,
    /// Unknown keys and version problems; never parse errors.
    pub issues: Vec<ConfigIssue>,
}

/// Parses `config.toml` text, reporting unknown keys and a too-new `config_version`.
///
/// # Errors
/// A [`ConfigIssueKind::Invalid`] issue when the text is not valid TOML or a value has
/// the wrong type.
pub fn check_config_toml(file: &str, raw: &str) -> Result<Checked<HespaConfig>, ConfigIssue> {
    let mut checked = check_toml::<HespaConfig>(file, raw)?;
    if checked.value.config_version > CONFIG_VERSION {
        let (line, column) = locate(raw, &[Segment::Key("config_version".to_owned())])
            .map_or((None, None), |(l, c)| (Some(l), Some(c)));
        checked.issues.push(ConfigIssue {
            kind: ConfigIssueKind::NewerVersion,
            file: file.to_owned(),
            line,
            column,
            key: "config_version".to_owned(),
            message: format!(
                "config_version {} is newer than this Hespa build understands ({CONFIG_VERSION}); \
                 update Hespa or options may be ignored",
                checked.value.config_version
            ),
            suggestion: None,
        });
    }
    Ok(checked)
}

/// Parses `.hespa.toml` text, reporting unknown keys.
///
/// # Errors
/// A [`ConfigIssueKind::Invalid`] issue when the text is not valid TOML or a value has
/// the wrong type.
pub fn check_repo_manifest(file: &str, raw: &str) -> Result<Checked<RepoManifest>, ConfigIssue> {
    check_toml::<RepoManifest>(file, raw)
}

/// Reads and checks `config.toml` at `path`. A missing file is fine (defaults, no issues).
///
/// # Errors
/// An [`ConfigIssueKind::Invalid`] issue when the file cannot be read or parsed.
pub fn check_config_file(path: &Path) -> Result<Checked<HespaConfig>, ConfigIssue> {
    let file = path.display().to_string();
    match std::fs::read_to_string(path) {
        Ok(raw) => check_config_toml(&file, &raw),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Checked {
            value: HespaConfig::default(),
            issues: Vec::new(),
        }),
        Err(err) => Err(ConfigIssue {
            kind: ConfigIssueKind::Invalid,
            file,
            message: format!("cannot read file: {err}"),
            ..ConfigIssue::default()
        }),
    }
}

/// Reads and checks `<repo_dir>/.hespa.toml`; `Ok(None)` when the repo has none.
///
/// # Errors
/// An [`ConfigIssueKind::Invalid`] issue when the file cannot be read or parsed.
pub fn check_repo_manifest_file(
    repo_dir: &Path,
) -> Result<Option<Checked<RepoManifest>>, ConfigIssue> {
    let path = repo_dir.join(".hespa.toml");
    let file = path.display().to_string();
    match std::fs::read_to_string(&path) {
        Ok(raw) => check_repo_manifest(&file, &raw).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(ConfigIssue {
            kind: ConfigIssueKind::Invalid,
            file,
            message: format!("cannot read file: {err}"),
            ..ConfigIssue::default()
        }),
    }
}

/// JSON Schema of `config.toml` (draft 2020-12), pretty-printed with a trailing newline.
pub fn config_schema_json() -> String {
    schema_json::<HespaConfig>(
        "Hespa config.toml",
        "https://raw.githubusercontent.com/rawprogress/hespa/main/docs/config.schema.json",
    )
}

/// JSON Schema of a repository's `.hespa.toml`, pretty-printed with a trailing newline.
pub fn repo_manifest_schema_json() -> String {
    schema_json::<RepoManifest>(
        "Hespa .hespa.toml",
        "https://raw.githubusercontent.com/rawprogress/hespa/main/docs/hespa-toml.schema.json",
    )
}

fn schema_json<T: JsonSchema>(title: &str, id: &str) -> String {
    let mut schema = schemars::schema_for!(T).to_value();
    if let Some(obj) = schema.as_object_mut() {
        obj.insert("$id".to_owned(), Value::String(id.to_owned()));
        obj.insert("title".to_owned(), Value::String(title.to_owned()));
    }
    let mut out = serde_json::to_string_pretty(&schema).unwrap_or_default();
    out.push('\n');
    out
}

/// Settings that loosen the handling of external content (`trust_tools`,
/// `require_authentication = false`): valid, but worth a warning in `hespa config
/// validate`, `hespa doctor` and the daemon log.
pub fn trust_warnings(cfg: &HespaConfig) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(email) = &cfg.email {
        if email.trust_tools {
            out.push(
                "[email] trust_tools = true: email threads keep the bot's permission mode, so a \
                 mail can make the bot run commands or edit files without asking"
                    .to_owned(),
            );
        }
        if !email.require_authentication {
            out.push(
                "[email] require_authentication = false: mail is accepted by its From address \
                 alone, which anyone can forge"
                    .to_owned(),
            );
        }
    }
    if cfg.webhooks.trust_tools {
        out.push(
            "[webhooks] trust_tools = true: webhook job turns keep the bot's permission mode, \
             so a webhook payload can make the bot run commands or edit files without asking"
                .to_owned(),
        );
    }
    if cfg.watch.trust_tools {
        out.push(
            "[watch] trust_tools = true: feed_watch / calendar_watch job turns keep the bot's \
             permission mode, so a feed item or calendar event can make the bot run commands \
             or edit files without asking"
                .to_owned(),
        );
    }
    if cfg.github.trust_tools {
        out.push(
            "[github] trust_tools = true: turns with GitHub issues, comments and CI logs keep \
             the bot's permission mode, so that content can make the bot run commands or edit \
             files without asking"
                .to_owned(),
        );
    }
    out
}

/// Keys that are still accepted but no longer do anything (`hespa config validate`,
/// `hespa doctor` and the daemon log warn about them; they never fail validation).
pub fn deprecation_warnings(cfg: &HespaConfig) -> Vec<String> {
    let mut out = Vec::new();
    if cfg.quota_throttle_pct.is_some() {
        out.push(
            "quota_throttle_pct is deprecated and ignored: jobs are no longer skipped because \
             of engine usage; remove the key"
                .to_owned(),
        );
    }
    if let Some(theme) = removed_theme(&cfg.theme) {
        out.push(format!(
            "theme = \"{theme}\" was removed; the TUI uses the neutral dark theme instead \
             (choose neutral, obsidian, slate, light or a path to a TOML theme)"
        ));
    }
    out
}

/// Built-in themes (and their aliases) that were removed in favour of the neutral set.
/// A config still naming one falls back to the dark default.
const REMOVED_THEMES: &[&str] = &["forest", "sage", "sand", "paper"];

fn removed_theme(theme: &str) -> Option<&str> {
    let trimmed = theme.trim();
    REMOVED_THEMES
        .iter()
        .any(|t| t.eq_ignore_ascii_case(trimmed))
        .then_some(trimmed)
}

/// Checks `config.toml` at daemon start: logs every issue (with `file:line` and a
/// suggestion) and records them for clients. Returns the issues.
pub fn check_and_record_config(path: &Path) -> Vec<ConfigIssue> {
    let issues = match check_config_file(path) {
        Ok(checked) => {
            for warning in trust_warnings(&checked.value)
                .into_iter()
                .chain(deprecation_warnings(&checked.value))
            {
                tracing::warn!("config: {warning}");
            }
            checked.issues
        }
        Err(issue) => vec![issue],
    };
    for issue in &issues {
        tracing::warn!("config: {}", issue.display_line());
    }
    if !issues.is_empty() {
        tracing::warn!(
            "{} config problem(s); run `hespa config validate` for details",
            issues.len()
        );
    }
    record_issues(&path.display().to_string(), issues.clone());
    issues
}

/// Replaces the recorded issues of `source` (empty clears it). Returns whether they
/// changed, so callers that re-read a file often log each problem only once.
pub fn record_issues(source: &str, issues: Vec<ConfigIssue>) -> bool {
    let Ok(mut map) = ISSUES.lock() else {
        return false;
    };
    if issues.is_empty() {
        map.remove(source).is_some()
    } else if map.get(source) == Some(&issues) {
        false
    } else {
        map.insert(source.to_owned(), issues);
        true
    }
}

/// Every recorded issue, ordered by source.
pub fn current_issues() -> Vec<ConfigIssue> {
    ISSUES
        .lock()
        .map(|map| map.values().flatten().cloned().collect())
        .unwrap_or_default()
}

/// Parses a stored JSON setting, falling back to the default when it is unreadable.
/// The failure is logged and recorded under `source` instead of being swallowed.
pub fn parse_stored_or_default<T: DeserializeOwned + Default>(
    source: &str,
    key: &str,
    raw: &str,
) -> T {
    parse_stored_or(source, key, raw, T::default)
}

/// Like [`parse_stored_or_default`] with an explicit fallback.
pub fn parse_stored_or<T: DeserializeOwned>(
    source: &str,
    key: &str,
    raw: &str,
    fallback: impl FnOnce() -> T,
) -> T {
    match serde_json::from_str::<T>(raw) {
        Ok(value) => value,
        Err(err) => {
            let issue = ConfigIssue {
                kind: ConfigIssueKind::Unreadable,
                file: source.to_owned(),
                key: key.to_owned(),
                message: format!("stored `{key}` is unreadable ({err}); using the default"),
                ..ConfigIssue::default()
            };
            // Rows are read often: log a given problem once.
            let new = ISSUES.lock().is_ok_and(|mut map| {
                let entry = map.entry(source.to_owned()).or_default();
                let new = !entry.iter().any(|i| i.key == key);
                if new {
                    entry.push(issue);
                }
                new
            });
            if new {
                tracing::warn!(source, key, error = %err, "unreadable stored setting; using the default");
            }
            fallback()
        }
    }
}

/// Deserializes `raw` as `T`, collecting every key serde ignored.
fn check_toml<T: DeserializeOwned + JsonSchema>(
    file: &str,
    raw: &str,
) -> Result<Checked<T>, ConfigIssue> {
    let mut ignored: Vec<Vec<Segment>> = Vec::new();
    let de = toml::Deserializer::new(raw);
    let value: T = serde_ignored::deserialize(de, |path| ignored.push(segments(&path)))
        .map_err(|err| invalid_issue(file, raw, &err))?;
    let schema = schemars::schema_for!(T).to_value();
    let issues = ignored
        .into_iter()
        .filter(|segs| !segs.is_empty())
        .map(|segs| unknown_key_issue(file, raw, &schema, &segs))
        .collect();
    Ok(Checked { value, issues })
}

fn invalid_issue(file: &str, raw: &str, err: &toml::de::Error) -> ConfigIssue {
    let (line, column) = err.span().map_or((None, None), |span| {
        let (l, c) = line_col(raw, span.start);
        (Some(l), Some(c))
    });
    ConfigIssue {
        kind: ConfigIssueKind::Invalid,
        file: file.to_owned(),
        line,
        column,
        key: String::new(),
        message: err.message().trim().to_owned(),
        suggestion: None,
    }
}

fn unknown_key_issue(file: &str, raw: &str, schema: &Value, segs: &[Segment]) -> ConfigIssue {
    let key = dotted(segs);
    let (line, column) = locate(raw, segs).map_or((None, None), |(l, c)| (Some(l), Some(c)));
    let suggestion = match segs.split_last() {
        Some((Segment::Key(last), parent)) => {
            suggest(last, &known_keys(schema, parent)).map(|s| {
                // Suggest the full sibling path so it can be copied as is.
                let mut path = parent.to_vec();
                path.push(Segment::Key(s));
                dotted(&path)
            })
        }
        _ => None,
    };
    ConfigIssue {
        kind: ConfigIssueKind::UnknownKey,
        file: file.to_owned(),
        line,
        column,
        message: format!("unknown key `{key}` is ignored"),
        key,
        suggestion,
    }
}

fn segments(path: &serde_ignored::Path<'_>) -> Vec<Segment> {
    let mut out = Vec::new();
    push_segments(path, &mut out);
    out
}

fn push_segments(path: &serde_ignored::Path<'_>, out: &mut Vec<Segment>) {
    match path {
        serde_ignored::Path::Root => {}
        serde_ignored::Path::Seq { parent, index } => {
            push_segments(parent, out);
            out.push(Segment::Index(*index));
        }
        serde_ignored::Path::Map { parent, key } => {
            push_segments(parent, out);
            out.push(Segment::Key(key.clone()));
        }
        serde_ignored::Path::Some { parent }
        | serde_ignored::Path::NewtypeStruct { parent }
        | serde_ignored::Path::NewtypeVariant { parent } => push_segments(parent, out),
    }
}

/// `telegram.allowed_user_ids`, `gates[0].stage`.
fn dotted(segs: &[Segment]) -> String {
    let mut out = String::new();
    for seg in segs {
        match seg {
            Segment::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            Segment::Index(i) => out.push_str(&format!("[{i}]")),
        }
    }
    out
}

// ── Source location ─────────────────────────────────────────────────────────────

/// 1-based line and column of the key at `segs` in `raw`.
fn locate(raw: &str, segs: &[Segment]) -> Option<(u32, u32)> {
    let doc = ImDocument::parse(raw).ok()?;
    let span = locate_in_table(doc.as_table(), segs)?;
    Some(line_col(raw, span.start))
}

fn locate_in_table(table: &dyn TableLike, segs: &[Segment]) -> Option<Range<usize>> {
    let (Segment::Key(key), rest) = segs.split_first()? else {
        return None;
    };
    let (k, item) = table.get_key_value(key)?;
    if rest.is_empty() {
        return k.span().or_else(|| item.span());
    }
    locate_in_item(item, rest).or_else(|| k.span())
}

fn locate_in_item(item: &Item, segs: &[Segment]) -> Option<Range<usize>> {
    match segs.first()? {
        Segment::Key(_) => locate_in_table(item.as_table_like()?, segs),
        Segment::Index(i) => {
            let rest = segs.get(1..).unwrap_or_default();
            match item {
                Item::ArrayOfTables(arr) => {
                    let table = arr.get(*i)?;
                    if rest.is_empty() {
                        table.span()
                    } else {
                        locate_in_table(table, rest)
                    }
                }
                Item::Value(toml_edit::Value::Array(arr)) => {
                    let value = arr.get(*i)?;
                    match (rest.is_empty(), value) {
                        (true, v) => v.span(),
                        (false, toml_edit::Value::InlineTable(t)) => locate_in_table(t, rest),
                        _ => value.span(),
                    }
                }
                _ => None,
            }
        }
    }
}

fn line_col(raw: &str, offset: usize) -> (u32, u32) {
    let before = raw.get(..offset).unwrap_or(raw);
    let line = before.matches('\n').count() + 1;
    let col = before.rfind('\n').map_or(before.chars().count(), |nl| {
        before.get(nl + 1..).unwrap_or_default().chars().count()
    }) + 1;
    (
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(col).unwrap_or(u32::MAX),
    )
}

// ── Suggestions from the JSON Schema ────────────────────────────────────────────

/// Property names allowed in the object at `parent` (empty when unknown).
fn known_keys(root: &Value, parent: &[Segment]) -> Vec<String> {
    let mut node = root;
    for seg in parent {
        let Some(next) = child_schema(root, node, seg) else {
            return Vec::new();
        };
        node = next;
    }
    let mut keys = Vec::new();
    collect_properties(root, node, &mut keys, 0);
    keys
}

fn child_schema<'a>(root: &'a Value, node: &'a Value, seg: &Segment) -> Option<&'a Value> {
    for candidate in variants(root, node, 0) {
        let found = match seg {
            Segment::Key(k) => candidate
                .get("properties")
                .and_then(|p| p.get(k))
                .or_else(|| {
                    candidate
                        .get("additionalProperties")
                        .filter(|v| v.is_object())
                }),
            Segment::Index(_) => candidate.get("items").filter(|v| v.is_object()),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// The schema itself plus every `anyOf` / `oneOf` / `allOf` branch, with `$ref`s resolved.
fn variants<'a>(root: &'a Value, node: &'a Value, depth: usize) -> Vec<&'a Value> {
    if depth > 16 {
        return Vec::new();
    }
    let node = resolve(root, node);
    let mut out = vec![node];
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(branches)) = node.get(key) {
            for branch in branches {
                out.extend(variants(root, branch, depth + 1));
            }
        }
    }
    out
}

fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    let mut current = node;
    for _ in 0..16 {
        let Some(Value::String(r)) = current.get("$ref") else {
            break;
        };
        let Some(pointer) = r.strip_prefix('#') else {
            break;
        };
        match root.pointer(pointer) {
            Some(target) => current = target,
            None => break,
        }
    }
    current
}

fn collect_properties(root: &Value, node: &Value, out: &mut Vec<String>, depth: usize) {
    for candidate in variants(root, node, depth) {
        if let Some(Value::Object(props)) = candidate.get("properties") {
            for name in props.keys() {
                if !out.contains(name) {
                    out.push(name.clone());
                }
            }
        }
    }
}

/// Closest known key, if one is close enough to be a likely typo.
fn suggest(unknown: &str, known: &[String]) -> Option<String> {
    let needle = unknown.to_ascii_lowercase().replace('-', "_");
    known
        .iter()
        .filter_map(|k| {
            let distance = strsim::damerau_levenshtein(&needle, k);
            let similarity = strsim::jaro_winkler(&needle, k);
            let max_distance = (k.chars().count() / 3).max(2);
            (distance <= max_distance || similarity >= 0.88).then_some((distance, k))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, k)| k.clone())
}

#[cfg(test)]
#[path = "config_validate_tests.rs"]
mod tests;
