//! Small text helpers shared by the OpenClaw and Hermes importers: markdown notes,
//! `SKILL.md` frontmatter, `.env` files, `${VAR}` substitution, name slugs.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::Value;

/// First non-empty line of `s`, truncated to `max` characters.
pub fn first_line(s: &str, max: usize) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() > max {
        let cut: String = line.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        line.to_owned()
    }
}

/// Lowercase `[a-z0-9-]` slug (bot / routine / library names). Empty input → `fallback`.
pub fn slug(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in raw.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Removes `<!-- … -->` comments.
pub fn strip_html_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Reads a UTF-8 file (BOM stripped). `None` when missing or unreadable.
pub fn read_text(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    Some(raw.strip_prefix('\u{feff}').unwrap_or(&raw).to_owned())
}

/// Placeholder values left in templates ("(pick something you like)", "TBD", …).
pub fn is_placeholder(value: &str) -> bool {
    let v = value.trim();
    v.is_empty()
        || (v.starts_with('(') && v.ends_with(')'))
        || (v.starts_with('<') && v.ends_with('>'))
        || (v.starts_with('[') && v.ends_with(']'))
        || matches!(
            v.to_ascii_lowercase().as_str(),
            "tbd" | "todo" | "n/a" | "-" | "?" | "unknown"
        )
}

/// One parsed markdown note: a labelled field (`- **Name:** Alex`) or free text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Field { label: String, value: String },
    Text(String),
}

/// Splits a markdown notes file into notes: bullets and paragraphs, headings and
/// comments dropped, `**Label:** value` bullets parsed as fields.
pub fn markdown_notes(md: &str) -> Vec<Note> {
    let cleaned = strip_html_comments(md);
    let mut notes = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let flush = |paragraph: &mut Vec<String>, notes: &mut Vec<Note>| {
        let joined = paragraph.join(" ");
        let joined = joined.trim();
        if !joined.is_empty() {
            notes.push(Note::Text(joined.to_owned()));
        }
        paragraph.clear();
    };
    let mut in_code = false;
    for raw in cleaned.lines() {
        let line = raw.trim();
        if line.starts_with("```") {
            in_code = !in_code;
            flush(&mut paragraph, &mut notes);
            continue;
        }
        if in_code {
            continue;
        }
        if line.is_empty() || line.starts_with('#') || line == "---" {
            flush(&mut paragraph, &mut notes);
            continue;
        }
        let bullet = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "));
        if let Some(item) = bullet {
            flush(&mut paragraph, &mut notes);
            let item = item
                .trim()
                .trim_start_matches("[ ] ")
                .trim_start_matches("[x] ");
            if let Some((label, value)) = parse_field(item) {
                // A field with a placeholder value carries nothing worth importing.
                if !is_placeholder(&value) {
                    notes.push(Note::Field { label, value });
                }
            } else if !is_placeholder(item) {
                notes.push(Note::Text(item.to_owned()));
            }
            continue;
        }
        paragraph.push(line.to_owned());
    }
    flush(&mut paragraph, &mut notes);
    notes
}

/// `**Label:** value` / `Label: value` (label ≤ 32 chars and ≤ 3 words).
fn parse_field(item: &str) -> Option<(String, String)> {
    let stripped = item.replace("**", "");
    let (label, value) = stripped.split_once(':')?;
    let label = label.trim();
    if label.is_empty()
        || label.len() > 32
        || label.split_whitespace().count() > 3
        || label.contains("http")
    {
        return None;
    }
    Some((label.to_owned(), value.trim().to_owned()))
}

/// `name` / `description` from a `SKILL.md` YAML frontmatter block.
pub fn skill_frontmatter(content: &str) -> (Option<String>, Option<String>) {
    let body = content.trim_start_matches('\u{feff}').trim_start();
    let Some(rest) = body.strip_prefix("---") else {
        return (None, None);
    };
    let Some(end) = rest.find("\n---") else {
        return (None, None);
    };
    let yaml = &rest[..end];
    let parsed: Option<Value> = serde_norway::from_str(yaml).ok();
    let get = |key: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    (get("name"), get("description"))
}

/// Parses a `.env` file: `KEY=VALUE`, optional `export `, quotes stripped, comments
/// ignored.
pub fn parse_env_file(content: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let mut value = value.trim();
        if let Some(stripped) = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        {
            value = stripped;
        } else if let Some((before, _)) = value.split_once(" #") {
            value = before.trim();
        }
        out.insert(key.to_owned(), value.to_owned());
    }
    out
}

/// If `s` is exactly one `${VAR}` / `$VAR` reference, returns `VAR`.
pub fn env_ref(s: &str) -> Option<String> {
    let t = s.trim();
    let name = t
        .strip_prefix("${")
        .and_then(|r| r.strip_suffix('}'))
        .map(|r| r.split(":-").next().unwrap_or(r))
        .or_else(|| t.strip_prefix('$'))?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then(|| name.to_owned())
}

/// Substitutes `${VAR}` / `${VAR:-fallback}` from `vars` (then the process
/// environment). `$${VAR}` stays a literal `${VAR}`. Unknown variables stay as written.
pub fn substitute(s: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("${") {
        if pos > 0 && rest[..pos].ends_with('$') {
            out.push_str(&rest[..pos - 1]);
            out.push_str("${");
            rest = &rest[pos + 2..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[pos..]);
            return out;
        };
        let inner = &after[..end];
        let (name, fallback) = match inner.split_once(":-") {
            Some((n, f)) => (n, Some(f)),
            None => (inner, None),
        };
        let value = vars
            .get(name)
            .cloned()
            .or_else(|| std::env::var(name).ok())
            .filter(|v| !v.is_empty());
        match (value, fallback) {
            (Some(v), _) => out.push_str(&v),
            (None, Some(f)) => out.push_str(f),
            (None, None) => out.push_str(&rest[pos..pos + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Expands a leading `~/` with the home directory.
pub fn expand_home(path: &str, home: &Path) -> std::path::PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else if path == "~" {
        home.to_path_buf()
    } else {
        std::path::PathBuf::from(path)
    }
}

/// Strings in a JSON array (or one string) as a list; numbers are stringified.
pub fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.trim().to_owned()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(s)) => s
            .split(',')
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect(),
        Some(Value::Number(n)) => vec![n.to_string()],
        _ => Vec::new(),
    }
}

/// Pushes `items` into `out`, skipping duplicates.
pub fn extend_unique(out: &mut Vec<String>, items: impl IntoIterator<Item = String>) {
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_notes_parse_fields_bullets_and_paragraphs() {
        let md = "# USER.md\n\n<!-- template -->\n- **Name:** Alex\n- **Pronouns:** (fill in)\n- Prefers short answers\n\nWorks on a\nhome lab.\n\n```\ncode\n```\n";
        let notes = markdown_notes(md);
        assert_eq!(
            notes,
            vec![
                Note::Field {
                    label: "Name".to_owned(),
                    value: "Alex".to_owned()
                },
                Note::Text("Prefers short answers".to_owned()),
                Note::Text("Works on a home lab.".to_owned()),
            ]
        );
    }

    #[test]
    fn env_and_substitution_helpers() {
        let env =
            parse_env_file("# c\nexport A=1\nB=\"two words\"\nC='x'\nD=val # note\nbad line\n");
        assert_eq!(env.get("A").map(String::as_str), Some("1"));
        assert_eq!(env.get("B").map(String::as_str), Some("two words"));
        assert_eq!(env.get("C").map(String::as_str), Some("x"));
        assert_eq!(env.get("D").map(String::as_str), Some("val"));
        assert_eq!(
            env_ref("${TELEGRAM_BOT_TOKEN}").as_deref(),
            Some("TELEGRAM_BOT_TOKEN")
        );
        assert_eq!(env_ref("$TOKEN").as_deref(), Some("TOKEN"));
        assert_eq!(env_ref("123:abc"), None);
        let vars: HashMap<String, String> = [("WS".to_owned(), "/w".to_owned())].into();
        assert_eq!(
            substitute(
                "${WS}/a ${HESPA_IMPORT_UNSET_X:-fb} $${WS} ${HESPA_IMPORT_UNSET_Y}",
                &vars
            ),
            "/w/a fb ${WS} ${HESPA_IMPORT_UNSET_Y}"
        );
        assert_eq!(slug("My Agent!", "x"), "my-agent");
        assert_eq!(slug("!!!", "fallback"), "fallback");
    }

    #[test]
    fn skill_frontmatter_reads_name_and_description() {
        let (name, desc) =
            skill_frontmatter("---\nname: weather\ndescription: \"Get the forecast\"\n---\n# W\n");
        assert_eq!(name.as_deref(), Some("weather"));
        assert_eq!(desc.as_deref(), Some("Get the forecast"));
        assert_eq!(skill_frontmatter("# no frontmatter"), (None, None));
    }
}
