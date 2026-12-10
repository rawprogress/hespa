//! Mappings shared by both importers: notes → memory facts, skill folders → library
//! skills, MCP server entries → library MCP items, schedules → routine specs.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use hespa_proto::LibraryItemKind;
use serde_json::{Map, Value};

use super::text::{self, Note};
use super::{ImportPlan, PlannedFact, PlannedLibraryItem};

/// Adds facts for parsed notes. Fields become `(subject, label, value)`, free text
/// becomes `(subject, note, text)`.
pub fn add_note_facts(plan: &mut ImportPlan, bot: Option<&str>, subject: &str, notes: Vec<Note>) {
    for note in notes {
        let (predicate, object) = match note {
            Note::Field { label, value } => (text::slug(&label, "note").replace('-', "_"), value),
            Note::Text(t) => ("note".to_owned(), t),
        };
        let object = object.trim().to_owned();
        if object.is_empty() {
            continue;
        }
        plan.add_fact(PlannedFact {
            bot: bot.map(str::to_owned),
            subject: subject.to_owned(),
            predicate,
            object,
        });
    }
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hub",
    ".archive",
    "node_modules",
    "__pycache__",
    ".venv",
];

/// Finds `SKILL.md` folders under `root` (recursive, max depth 4).
pub fn find_skill_dirs(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, 0, &mut out);
    out.sort();
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    if dir.join("SKILL.md").is_file() {
        out.push(dir.to_path_buf());
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() && !SKIP_DIRS.contains(&name.as_str()) {
            walk(&path, depth + 1, out);
        }
    }
}

/// Adds the skills found under `root` to the plan. `exclude` holds skill names to skip
/// (with `exclude_reason`).
pub fn add_skills(
    plan: &mut ImportPlan,
    root: &Path,
    assign_to: &[String],
    source_label: &str,
    exclude: &HashSet<String>,
    exclude_reason: &str,
) {
    for dir in find_skill_dirs(root) {
        let Some(content) = text::read_text(&dir.join("SKILL.md")) else {
            continue;
        };
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (fm_name, fm_desc) = text::skill_frontmatter(&content);
        let name = text::slug(fm_name.as_deref().unwrap_or(&folder), &folder);
        if exclude.contains(&name) || exclude.contains(&folder) {
            plan.skip(format!("skill `{name}`"), exclude_reason.to_owned());
            continue;
        }
        let extra_files = fs::read_dir(&dir)
            .map(|it| it.flatten().filter(|e| e.file_name() != "SKILL.md").count())
            .unwrap_or(0);
        if extra_files > 0 {
            plan.notes.push(format!(
                "skill `{name}` has {extra_files} supporting file(s) next to SKILL.md in {}; only SKILL.md is imported, copy the rest into the bot workspace if the skill needs them",
                dir.display()
            ));
        }
        plan.add_library_item(PlannedLibraryItem {
            kind: LibraryItemKind::Skill,
            name,
            description: fm_desc.unwrap_or_default(),
            content,
            assign_to: assign_to.to_vec(),
            source: source_label.to_owned(),
        });
    }
}

/// Converts a source MCP server definition to a `.mcp.json` entry. Literal `env` /
/// `headers` secrets become `${NAME}` placeholders unless `include_secrets`; returns the
/// entry and the variables the user must set.
pub fn mcp_entry(def: &Map<String, Value>, include_secrets: bool) -> Option<(Value, Vec<String>)> {
    let mut entry = Map::new();
    let mut needs = Vec::new();
    if let Some(cmd) = def.get("command").and_then(Value::as_str) {
        entry.insert("command".to_owned(), Value::String(cmd.to_owned()));
        let args = text::string_list(def.get("args"));
        if !args.is_empty() {
            entry.insert(
                "args".to_owned(),
                Value::Array(args.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(cwd) = def.get("cwd").and_then(Value::as_str) {
            entry.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
        }
    } else if let Some(url) = def.get("url").and_then(Value::as_str) {
        let transport = def
            .get("transport")
            .or_else(|| def.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("http");
        let kind = if transport.contains("sse") {
            "sse"
        } else {
            "http"
        };
        entry.insert("type".to_owned(), Value::String(kind.to_owned()));
        entry.insert("url".to_owned(), Value::String(url.to_owned()));
    } else {
        return None;
    }
    for key in ["env", "headers"] {
        let Some(map) = def.get(key).and_then(Value::as_object) else {
            continue;
        };
        let mut out = Map::new();
        for (name, value) in map {
            let raw = match value {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            let value = if text::env_ref(&raw).is_some() || include_secrets {
                raw
            } else {
                let var = if key == "env" {
                    name.clone()
                } else {
                    format!(
                        "MCP_HEADER_{}",
                        text::slug(name, "value")
                            .replace('-', "_")
                            .to_ascii_uppercase()
                    )
                };
                needs.push(var.clone());
                if key == "headers" && raw.to_ascii_lowercase().starts_with("bearer ") {
                    format!("Bearer ${{{var}}}")
                } else {
                    format!("${{{var}}}")
                }
            };
            out.insert(name.clone(), Value::String(value));
        }
        if !out.is_empty() {
            entry.insert(key.to_owned(), Value::Object(out));
        }
    }
    Some((Value::Object(entry), needs))
}

/// Adds one MCP server to the plan.
pub fn add_mcp_server(
    plan: &mut ImportPlan,
    name: &str,
    def: &Value,
    assign_to: &[String],
    include_secrets: bool,
    source_label: &str,
) {
    let Some(obj) = def.as_object() else {
        plan.skip(format!("MCP server `{name}`"), "not an object");
        return;
    };
    if obj.get("enabled").and_then(Value::as_bool) == Some(false) {
        plan.skip(format!("MCP server `{name}`"), "disabled in the source");
        return;
    }
    let Some((entry, needs)) = mcp_entry(obj, include_secrets) else {
        plan.skip(
            format!("MCP server `{name}`"),
            "neither `command` nor `url` set",
        );
        return;
    };
    if !needs.is_empty() {
        plan.notes.push(format!(
            "MCP server `{name}`: set {} for the daemon (secret values were not copied; use --include-secrets to copy them)",
            needs.join(", ")
        ));
    }
    plan.add_library_item(PlannedLibraryItem {
        kind: LibraryItemKind::Mcp,
        name: text::slug(name, "mcp"),
        description: format!("Imported MCP server `{name}`"),
        content: entry.to_string(),
        assign_to: assign_to.to_vec(),
        source: source_label.to_owned(),
    });
}

/// `true` when `tz` means UTC.
pub fn is_utc(tz: &str) -> bool {
    matches!(
        tz.trim().to_ascii_lowercase().as_str(),
        "utc" | "etc/utc" | "z" | "gmt" | "etc/gmt" | "+00:00"
    )
}
