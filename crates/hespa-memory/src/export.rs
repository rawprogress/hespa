//! `hespa memory export`: JSON (machine-readable, lossless) and Markdown (human-readable).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use hespa_proto::{EpistemicState, MemoryExport, MemoryExportFormat, MemoryFact};
use serde::Serialize;
use uuid::Uuid;

/// Identifier of the JSON export document.
pub const EXPORT_FORMAT_ID: &str = "hespa.memory.export";

/// Version of the JSON export document layout.
pub const EXPORT_VERSION: u32 = 1;

#[derive(Serialize)]
struct JsonExport<'a> {
    format: &'static str,
    version: u32,
    exported_at: DateTime<Utc>,
    fact_count: usize,
    /// Bot id → bot name for bot-scoped facts.
    bots: &'a HashMap<Uuid, String>,
    facts: &'a [MemoryFact],
}

/// Renders `facts` (as returned by `MemoryStore::export_facts`) in `format`.
/// `bot_names` labels bot-scoped facts.
pub fn render(
    facts: &[MemoryFact],
    format: MemoryExportFormat,
    now: DateTime<Utc>,
    bot_names: &HashMap<Uuid, String>,
) -> MemoryExport {
    let content = match format {
        MemoryExportFormat::Json => render_json(facts, now, bot_names),
        MemoryExportFormat::Markdown => render_markdown(facts, now, bot_names),
    };
    MemoryExport {
        format,
        filename: format!(
            "hespa-memory-{}.{}",
            now.format("%Y-%m-%d"),
            format.extension()
        ),
        content,
        fact_count: u32::try_from(facts.len()).unwrap_or(u32::MAX),
    }
}

fn render_json(
    facts: &[MemoryFact],
    now: DateTime<Utc>,
    bot_names: &HashMap<Uuid, String>,
) -> String {
    let used: HashMap<Uuid, String> = bot_names
        .iter()
        .filter(|(id, _)| facts.iter().any(|f| f.bot_id == Some(**id)))
        .map(|(id, name)| (*id, name.clone()))
        .collect();
    let doc = JsonExport {
        format: EXPORT_FORMAT_ID,
        version: EXPORT_VERSION,
        exported_at: now,
        fact_count: facts.len(),
        bots: &used,
        facts,
    };
    let mut out = serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".to_owned());
    out.push('\n');
    out
}

/// Markdown table cells and list items must not break on `|` or newlines.
fn inline(text: &str) -> String {
    text.replace(['\n', '\r'], " ").replace('|', "\\|")
}

fn render_markdown(
    facts: &[MemoryFact],
    now: DateTime<Utc>,
    bot_names: &HashMap<Uuid, String>,
) -> String {
    let current = facts.iter().filter(|f| f.valid_until.is_none()).count();
    let historical = facts.len() - current;
    let mut out = String::from("# Hespa memory export\n\n");
    out.push_str(&format!(
        "Exported {} · {} facts ({current} current, {historical} historical)\n",
        now.format("%Y-%m-%d %H:%M UTC"),
        facts.len()
    ));

    // `export_facts` orders by folded subject, so equal subjects are adjacent.
    let mut current_subject: Option<String> = None;
    for fact in facts {
        let subject_key = crate::text::fold_key(&fact.subject);
        if current_subject.as_deref() != Some(subject_key.as_str()) {
            out.push_str(&format!("\n## {}\n\n", inline(&fact.subject)));
            current_subject = Some(subject_key);
        }
        let epistemic = match fact.epistemic {
            EpistemicState::Confirmed => "confirmed",
            EpistemicState::Inferred => "inferred",
        };
        let scope = match fact.bot_id {
            None => "global".to_owned(),
            Some(id) => match bot_names.get(&id) {
                Some(name) => format!("bot {name}"),
                None => format!("bot {}", &id.to_string()[..8]),
            },
        };
        let id = fact.id.to_string();
        let short = &id[..8];
        let line = match fact.valid_until {
            None => format!(
                "- **{}**: {} — {epistemic} · {scope} · since {} · `{short}`\n",
                inline(&fact.predicate),
                inline(&fact.object),
                fact.valid_from.format("%Y-%m-%d"),
            ),
            Some(until) => format!(
                "- ~~**{}**: {}~~ — {epistemic} · {scope} · {} → {}{} · `{short}`\n",
                inline(&fact.predicate),
                inline(&fact.object),
                fact.valid_from.format("%Y-%m-%d"),
                until.format("%Y-%m-%d"),
                fact.invalidation_reason
                    .as_deref()
                    .map(|r| format!(" ({})", inline(r)))
                    .unwrap_or_default(),
            ),
        };
        out.push_str(&line);
    }
    if facts.is_empty() {
        out.push_str("\nNo facts.\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(
        subject: &str,
        predicate: &str,
        object: &str,
        until: Option<DateTime<Utc>>,
    ) -> MemoryFact {
        let at = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        MemoryFact {
            id: Uuid::new_v4(),
            bot_id: None,
            subject: subject.to_owned(),
            predicate: predicate.to_owned(),
            object: object.to_owned(),
            valid_from: at,
            valid_until: until,
            observed_at: at,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: 0.0,
            access_count: 1,
            superseded_by: None,
            invalidation_reason: until.map(|_| "superseded by `neovim`".to_owned()),
        }
    }

    #[test]
    fn markdown_groups_by_subject_and_strikes_history() {
        let now = Utc::now();
        let facts = vec![
            fact("user", "editor", "vim", Some(now)),
            fact("user", "editor", "neovim | lazy", None),
            fact("api", "port", "8080", None),
        ];
        let export = render(&facts, MemoryExportFormat::Markdown, now, &HashMap::new());
        assert_eq!(export.fact_count, 3);
        assert!(export.filename.ends_with(".md"));
        let md = &export.content;
        assert!(md.contains("3 facts (2 current, 1 historical)"), "{md}");
        assert_eq!(md.matches("## user").count(), 1, "{md}");
        assert!(md.contains("- ~~**editor**: vim~~ — confirmed · global · 2026-03-01 →"));
        assert!(md.contains("(superseded by `neovim`)"));
        assert!(
            md.contains("- **editor**: neovim \\| lazy — confirmed · global · since 2026-03-01")
        );
    }

    #[test]
    fn json_export_is_versioned_and_lossless() {
        let now = Utc::now();
        let bot = Uuid::new_v4();
        let mut scoped = fact("user", "likes", "tea", None);
        scoped.bot_id = Some(bot);
        let facts = vec![scoped.clone(), fact("api", "port", "8080", None)];
        let names = HashMap::from([
            (bot, "claude-dev".to_owned()),
            (Uuid::new_v4(), "x".to_owned()),
        ]);
        let export = render(&facts, MemoryExportFormat::Json, now, &names);
        let value: serde_json::Value = serde_json::from_str(&export.content).unwrap_or_default();
        assert_eq!(value["format"], EXPORT_FORMAT_ID);
        assert_eq!(value["version"], 1);
        assert_eq!(value["fact_count"], 2);
        assert_eq!(value["bots"].as_object().map(|m| m.len()), Some(1));
        let parsed: Vec<MemoryFact> =
            serde_json::from_value(value["facts"].clone()).unwrap_or_default();
        assert_eq!(parsed[0], scoped);
    }
}
