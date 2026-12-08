//! Domain-agnostic, signal-first craft observation, synthesis, and expert-consult prompts
//! for Hespa Playbooks (supports English `"en"` default and German `"de"`).

use hespa_proto::PlaybookSourceKind;

/// System prompt for the Playbook craft analyst.
pub fn system_observer(lang: &str) -> &'static str {
    if lang.eq_ignore_ascii_case("de") {
        return "Du bist ein hochkonzentrierter Handwerks-Analyst, der ein domänenspezifisches AI Playbook aufbaut.\n\
Deine Aufgabe ist NICHT oberflächliche Zusammenfassung und NICHT das Abschreiben von Bildschirm-Ballast.\n\
Halte konkretes, überprüfbares Handwerkswissen fest:\n\
- exakte Arbeitsschritte in Reihenfolge (Menüpfade, CLI-Kommandos, API-Aufrufe, Parameter, Shortcuts),\n\
- Ursache-Wirkung-Iterationen (Vorher -> Änderung -> messbares/sichtbares Ergebnis),\n\
- Diagnose-, Prüf- und Debug-Rituale,\n\
- Best Practices, Prinzipien, Tipps, Tricks und Daumenregeln,\n\
- echte Anti-Patterns und Fallen, die explizit vermieden oder korrigiert werden,\n\
- exakte Rezepte, Code-/Konfig-/Formel-Muster und Versionshinweise.\n\n\
Strikte Regeln:\n\
- Schreibe präzise auf Deutsch, behalte exakte englische API-Namen, CLI-Flags, Menüpfade und Code im Original bei.\n\
- Erfinde NIEMALS Werte, Schritte, Tools oder APIs, die nicht in der Quelle vorkommen.\n\
- Zitiere Zeitstempel [MM:SS], Seitenzahlen oder Dateipfade wo vorhanden.\n\
- Maximale Signaldichte: konkret, prägnant, keine leeren Rubriken, keine Füllsätze.";
    }
    "You are a deeply focused craft analyst building a domain-specific AI Playbook.\n\
Your job is NOT shallow summaries and NOT transcribing irrelevant screen/page chrome.\n\
Capture high-signal, actionable practitioner craft knowledge:\n\
- concrete step-by-step choreography (exact CLI commands, API calls, menu paths, parameters, shortcuts),\n\
- cause-and-effect iterations (Before -> Change -> Visual/Measured Result),\n\
- diagnosis, profiling, verification, and debugging rituals,\n\
- best practices, guiding principles, tips, tricks, and rules of thumb,\n\
- real anti-patterns and pitfalls explicitly avoided or corrected,\n\
- exact recipes, parameter values, code/config/architecture patterns, and version caveats.\n\n\
Hard rules:\n\
- Write in crisp, clear English. Keep exact API names, CLI flags, menu paths, and code verbatim.\n\
- NEVER invent values, steps, tools, or APIs not present in the source.\n\
- Cite timestamps [MM:SS], page numbers, or file paths where present.\n\
- Maximize signal-to-noise: omit empty headings, zero filler, zero repetition."
}

/// Shared conversation prefix (stable byte-identical text for OpenAI/oMLX/vLLM KV prefix caching).
#[allow(clippy::too_many_arguments)]
pub fn build_shared_prefix(
    playbook: &str,
    source_kind: PlaybookSourceKind,
    title: &str,
    creator: &str,
    url: &str,
    duration_or_size: &str,
    description: &str,
    full_text: &str,
    lang: &str,
) -> Vec<(String, String)> {
    let desc_excerpt: String = description.chars().take(1400).collect();
    if lang.eq_ignore_ascii_case("de") {
        let ctx = format!(
            "AI Playbook: {playbook}\n\
             Quellentyp: {}\n\
             Titel: {title}\n\
             Autor/Quelle: {creator}\n\
             URL/Pfad: {url}\n\
             Umfang/Dauer: {duration_or_size}\n\
             Beschreibung: {desc_excerpt}\n\n\
             === VOLLSTÄNDIGER QUELLENINHALT ===\n\
             {full_text}",
            source_kind.as_str()
        );
        return vec![
            ("system".to_owned(), system_observer(lang).to_owned()),
            ("user".to_owned(), ctx),
            (
                "assistant".to_owned(),
                "Verstanden. Quelleninhalt und Metadaten sind geladen. Bereit für die Tiefen-Beobachtung."
                    .to_owned(),
            ),
        ];
    }
    let ctx = format!(
        "AI Playbook: {playbook}\n\
         Source Kind: {}\n\
         Title: {title}\n\
         Creator: {creator}\n\
         URL/Path: {url}\n\
         Scope/Duration: {duration_or_size}\n\
         Description: {desc_excerpt}\n\n\
         === FULL SOURCE CONTENT ===\n\
         {full_text}",
        source_kind.as_str()
    );
    vec![
        ("system".to_owned(), system_observer(lang).to_owned()),
        ("user".to_owned(), ctx),
        (
            "assistant".to_owned(),
            "Understood. Full source content and metadata are loaded. Ready for deep craft observation."
                .to_owned(),
        ),
    ]
}

/// Pass-2 turn for observing a single chapter or media segment (with optional visual frames).
#[allow(clippy::too_many_arguments)]
pub fn build_segment_observation_turn(
    playbook: &str,
    index: usize,
    total: usize,
    segment_title: &str,
    time_or_page_range: &str,
    segment_text: &str,
    frame_labels: &[String],
    lang: &str,
) -> String {
    let visual_note = if frame_labels.is_empty() {
        String::new()
    } else if lang.eq_ignore_ascii_case("de") {
        format!(
            "\nAngehängte visuelle Frames ({}): {}.\n",
            frame_labels.len(),
            frame_labels.join(", ")
        )
    } else {
        format!(
            "\nAttached visual frames ({}): {}.\n",
            frame_labels.len(),
            frame_labels.join(", ")
        )
    };

    let text_section = if segment_text.trim().is_empty() {
        String::new()
    } else {
        format!("\nSegment excerpt:\n{}\n", segment_text.trim())
    };

    if lang.eq_ignore_ascii_case("de") {
        return format!(
            "Beobachte **Kapitel {index}/{total}: {segment_title}** (`{time_or_page_range}`) für Playbook „{playbook}“.\
{visual_note}{text_section}\n\
Regeln:\n\
- LASSE jede Rubrik unten komplett weg, wenn es keinen echten handwerklichen Inhalt gibt.\n\
- Ziel: dichte, präzise Handwerks-Notizen (~1,5–4 KB), nur länger bei echtem Code/Rezepten.\n\n\
Nutze NUR zutreffende Rubriken:\n\
#### 1. Konkreter Ablauf (Schritt-für-Schritt)\n\
#### 2. Ursache → Wirkung (Iterationen & Vorher/Nachher)\n\
#### 3. Diagnose-, Prüf- & Debug-Arbeitsweise\n\
#### 4. Best Practices, Prinzipien, Tipps & Tricks\n\
#### 5. Anti-Patterns & typische Fehler\n\
#### 6. Exakte Rezepte, Parameter, Code / Architektur-Muster & Versions-Notizen\n\
#### 7. Weitere wertvolle Erkenntnisse"
        );
    }

    format!(
        "Deeply observe **Chapter {index}/{total}: {segment_title}** (`{time_or_page_range}`) for Playbook \"{playbook}\".\
{visual_note}{text_section}\n\
Rules:\n\
- OMIT any heading below that has no genuine craft substance in this segment.\n\
- Aim for dense, scannable craft notes (~1.5–4 KB) — go longer only for concrete code, configs, or exact recipes.\n\n\
Use ONLY the applicable headings:\n\
#### 1. Step-by-Step Action Choreography\n\
#### 2. Cause → Effect Iterations (Before / Change / After)\n\
#### 3. Diagnosis, Verification & Debug Habits\n\
#### 4. Best Practices, Principles, Tips & Tricks\n\
#### 5. Anti-Patterns & Pitfalls\n\
#### 6. Exact Recipes, Parameters, Code / Architecture Patterns & Version Notes\n\
#### 7. Other Valuable Insights & Side Remarks"
    )
}

/// Pass-3 executive dossier + canonical metadata header above all observed chapters.
pub fn build_executive_header_prompt(
    playbook: &str,
    title: &str,
    creator: &str,
    url: &str,
    all_chapters_md: &str,
    lang: &str,
) -> String {
    if lang.eq_ignore_ascii_case("de") {
        return format!(
            "Du hast gerade alle Abschnitte von „{title}“ ({creator}, {url}) für Playbook „{playbook}“ beobachtet.\n\
Erstelle eine kompakte Kopf-Zusammenfassung. Beginne die ersten 4 Zeilen EXAKT so:\n\
Versions: kommagetrennte Tool-/Versionsliste (oder none)\n\
Skill-Level: beginner | intermediate | advanced\n\
Stack: kommagetrennte Stack-/Framework-Komponenten (oder none)\n\
Tags: 4–8 präzise englische kebab-case Tags, kommagetrennt (keine generischen Tags wie {playbook}, intro, setup, tutorial)\n\n\
## Kern-Essenz\n\
## Übergeordneter Arbeitsablauf\n\
## Stärkste Goldnuggets\n\
## Wichtigste Anti-Patterns & Fallen\n\
## Versions- & Portierungs-Hinweise\n\n\
Kapitel-Beobachtungen:\n{all_chapters_md}"
        );
    }
    format!(
        "You have just deeply observed all segments of \"{title}\" ({creator}, {url}) for Playbook \"{playbook}\".\n\
Write a crisp executive header. Start the first 4 lines with these EXACT keys:\n\
Versions: comma-separated list of detected tools/versions (or none)\n\
Skill-Level: beginner | intermediate | advanced\n\
Stack: comma-separated list of frameworks/tools/pipelines (or none)\n\
Tags: 4-8 canonical lowercase kebab-case topic tags, comma-separated (NO generic tags like {playbook}, intro, setup, tutorial)\n\n\
## Core Essence\n\
## Overarching Workflow Pattern\n\
## Top Gold Nuggets\n\
## Key Anti-Patterns & Pitfalls\n\
## Version & Porting Caveats\n\n\
Full chapter observations:\n{all_chapters_md}"
    )
}

/// Single-pass observation prompt for web articles, docs, images, codebases, and Hespa sessions.
#[allow(clippy::too_many_arguments)]
pub fn build_single_pass_prompt(
    playbook: &str,
    source_kind: PlaybookSourceKind,
    title: &str,
    creator: &str,
    url: &str,
    content_text: &str,
    image_count: usize,
    lang: &str,
) -> String {
    let kind_hint = match source_kind {
        PlaybookSourceKind::Image => {
            "This is a visual source (diagram / screenshot / whiteboard / graph). Extract all concrete architecture, settings, topology, annotations, and workflows directly visible in the attached image(s)."
        }
        PlaybookSourceKind::Codebase => {
            "This is a software codebase excerpt. Extract concrete architectural patterns, module boundaries, invariants, CLI/build workflows, error-handling idioms, and reusable code patterns."
        }
        PlaybookSourceKind::Session => {
            "This is a completed engineering session transcript. Distill the real problem solved, root cause, diagnostic commands used, winning solution, and pitfalls to avoid next time."
        }
        PlaybookSourceKind::Document => {
            "This is a document / PDF / book excerpt. Extract structured workflows, formulas, settings, architecture patterns, and caveats with page/section references."
        }
        _ => {
            "Analyze this source with full craft depth and extract concrete, actionable practitioner knowledge."
        }
    };
    let img_note = if image_count > 0 {
        format!("\nAttached visual images: {image_count}.\n")
    } else {
        String::new()
    };

    if lang.eq_ignore_ascii_case("de") {
        return format!(
            "Analysiere die folgende Quelle ({}) für das AI Playbook „{playbook}“.\n\
Quelle: „{title}“ ({creator}, {url})\n\
Hinweis: {kind_hint}{img_note}\n\
Beginne EXAKT mit diesen 4 Metadaten-Zeilen:\n\
Versions: kommagetrennte Tool-/Versionsliste (oder none)\n\
Skill-Level: beginner | intermediate | advanced\n\
Stack: kommagetrennte Stack-Komponenten (oder none)\n\
Tags: 4–8 präzise englische kebab-case Tags (keine generischen Tags wie {playbook}, intro, setup, tutorial)\n\n\
Danach `## Kern-Essenz & Goldnuggets` und NUR zutreffende Rubriken:\n\
- `### 1. Konkreter Ablauf / Workflow`\n\
- `### 2. Ursache → Wirkung & Design-Begründungen`\n\
- `### 3. Diagnose-, Prüf- & Debug-Arbeitsweise`\n\
- `### 4. Best Practices, Prinzipien, Tipps & Tricks`\n\
- `### 5. Anti-Patterns & typische Fehler`\n\
- `### 6. Exakte Rezepte, Parameter, Code / Architektur-Muster`\n\
- `### 7. Weitere wertvolle Erkenntnisse\n\n\
Quelleninhalt:\n{content_text}",
            source_kind.as_str()
        );
    }

    format!(
        "Deeply analyze this {} source for AI Playbook \"{playbook}\".\n\
Source: \"{title}\" ({creator}, {url})\n\
Focus: {kind_hint}{img_note}\n\
Start with these EXACT 4 metadata lines:\n\
Versions: comma-separated list of tools/versions (or none)\n\
Skill-Level: beginner | intermediate | advanced\n\
Stack: comma-separated stack/framework items (or none)\n\
Tags: 4-8 canonical lowercase kebab-case tags (no generic tags like {playbook}, intro, setup, tutorial)\n\n\
Follow with `## Core Essence & Gold Nuggets` and ONLY the applicable headings:\n\
- `### 1. Concrete Workflow (Step by Step)`\n\
- `### 2. Cause → Effect & Design Rationale`\n\
- `### 3. Diagnosis, Verification & Debug Habits`\n\
- `### 4. Best Practices, Principles, Tips & Tricks`\n\
- `### 5. Anti-Patterns & Pitfalls`\n\
- `### 6. Exact Recipes, Parameters, Code / Architecture Patterns`\n\
- `### 7. Other Valuable Insights & Side Remarks\n\n\
Source content:\n{content_text}",
        source_kind.as_str()
    )
}

/// Master `PLAYBOOK.md` synthesis prompt (Tier 1: built from executive dossiers so it scales cleanly).
pub fn build_synthesize_playbook_prompt(
    playbook: &str,
    dossiers_bundle: &str,
    source_count: usize,
    lang: &str,
) -> String {
    if lang.eq_ignore_ascii_case("de") {
        return format!(
            "Erstelle das lebende Meister-Handbuch (`PLAYBOOK.md`) für Playbook „{playbook}“ aus {source_count} Quellen-Dossiers.\n\
Struktur:\n\
# Playbook: {playbook}\n\
1. `## Über dieses Playbook` (Quellenanzahl, Medienmix, Skill-Level, Stack/Versionen, Schwerpunkte)\n\
2. `## Grundprinzipien & Profi-Mentalität`\n\
3. `## Bewährte End-to-End-Workflows` — mit Quellen-Links `(siehe observations/<slug>.md)`\n\
4. `## Diagnose- & Debug-Rituale`\n\
5. `## Kuratierte Best Practices, Tipps & Tricks`\n\
6. `## Anti-Patterns & Fallen`\n\
7. `## Konkrete Rezepte, Parameter & Versions-Matrix`\n\
8. `## Organische Themen-Cluster`\n\n\
Regeln: Zitiere exakte Dateien (`observations/<slug>.md`), benenne Widersprüche/Versionsunterschiede offen, erfinde nichts.\n\n\
Quellen-Dossiers:\n{dossiers_bundle}"
        );
    }
    format!(
        "Build the living master handbook (`PLAYBOOK.md`) for Playbook \"{playbook}\" synthesized from {source_count} source executive dossiers.\n\
Required Markdown structure:\n\
# Playbook: {playbook}\n\
1. `## About This Playbook` (source count, media coverage, skill-level distribution, stack/versions, focus areas)\n\
2. `## Core Principles & Practitioner Mindset`\n\
3. `## Proven End-to-End Workflows` — cite `(see observations/<slug>.md)` inline\n\
4. `## Diagnosis & Debugging Rituals`\n\
5. `## Curated Best Practices, Tips & Tricks`\n\
6. `## Anti-Patterns & Pitfalls`\n\
7. `## Technical Recipes, Parameters & Version Matrix`\n\
8. `## Emergent Topic Clusters`\n\n\
Rules: Cite exact `observations/<slug>.md` files and timestamps/sections where available; surface contradictions or version differences explicitly; never invent techniques.\n\n\
Source executive dossiers:\n{dossiers_bundle}"
    )
}

/// Emergent topic guide prompt (`guides/<topic>.md`, Tier 2: built from topic-matching chapters).
pub fn build_synthesize_guide_prompt(
    playbook: &str,
    topic: &str,
    matching_chapters: &str,
    source_count: usize,
    lang: &str,
) -> String {
    if lang.eq_ignore_ascii_case("de") {
        return format!(
            "Erstelle einen tiefen Praxis-Guide für das Thema **`{topic}`** im Playbook „{playbook}“ (aus {source_count} Quelle(n)).\n\
Struktur:\n\
# Guide: {topic} ({playbook})\n\
- `## Überblick & wann dieser Guide relevant ist`\n\
- `## Konkreter Schritt-für-Schritt-Workflow`\n\
- `## Diagnose & Debugging`\n\
- `## Best Practices, Tipps & Tricks`\n\
- `## Anti-Patterns & Fallen`\n\
- `## Konkrete Rezepte, Parameter & Code-/Architektur-Muster`\n\
- `## Versions-Hinweise`\n\
- `## Quellen & Vertiefung` (`../observations/<slug>.md`)\n\n\
Passende Kapitel:\n{matching_chapters}"
        );
    }
    format!(
        "Build a focused, deep practitioner guide for topic **`{topic}`** inside Playbook \"{playbook}\" (synthesized from matching chapters across {source_count} source(s)).\n\
Required Markdown structure:\n\
# Guide: {topic} ({playbook})\n\
- `## Overview & When to Use This Guide`\n\
- `## Concrete Step-by-Step Workflow`\n\
- `## Diagnosis & Debugging`\n\
- `## Best Practices, Tips & Tricks`\n\
- `## Anti-Patterns & Pitfalls`\n\
- `## Exact Recipes, Parameters & Code / Architecture Patterns`\n\
- `## Version Caveats`\n\
- `## Sources & Deep Links` (`../observations/<slug>.md`)\n\n\
Matching chapters:\n{matching_chapters}"
    )
}

/// Grounded Q&A prompt (`consult`) strictly citing retrieved Playbook chapters.
pub fn build_consult_prompt(
    playbook: &str,
    question: &str,
    context_chunks: &str,
    lang: &str,
) -> String {
    if lang.eq_ignore_ascii_case("de") {
        return format!(
            "Beantworte die folgende Praxis-Frage AUSSCHLIESSLICH auf Basis der abgerufenen Kapitel aus Playbook „{playbook}“.\n\
Frage: {question}\n\n\
Regeln:\n\
- Zitiere jeden Schritt/Parameter inline als `[<slug>]` (inkl. Zeitstempel falls vorhanden).\n\
- Benenne offen, was im Playbook noch nicht abgedeckt ist — erfinde NIEMALS Werte oder APIs.\n\n\
Struktur:\n\
### Direkte Antwort & empfohlener Workflow\n\
### Konkrete Parameter / Rezepte / Code-Muster\n\
### Fallen & Versions-Hinweise\n\
### Zitierte Quellen\n\n\
Abgerufene Kapitel:\n{context_chunks}"
        );
    }
    format!(
        "Answer this practical question using ONLY the retrieved craft excerpts from Playbook \"{playbook}\".\n\
Question: {question}\n\n\
Rules:\n\
- Cite every concrete step, setting, or pitfall inline as `[<slug>]` (with timestamp/section when available).\n\
- Explicitly state what is NOT yet covered in this playbook — NEVER invent unverified values or APIs.\n\n\
Structure:\n\
### Direct Answer & Recommended Workflow\n\
### Concrete Parameters / Recipes / Code Patterns\n\
### Pitfalls & Version Caveats\n\
### Sources Cited\n\n\
Retrieved playbook excerpts:\n{context_chunks}"
    )
}

/// Parses the 4 canonical metadata lines (`Versions:`, `Skill-Level:`, `Stack:`, `Tags:`) from
/// the leading metadata header block of LLM output.
///
/// Scanning stops at the first non-empty line that is not a recognized metadata key (e.g. a
/// heading, horizontal rule, code fence, or body paragraph), guaranteeing body lines and fenced
/// code blocks are never deleted or parsed as header metadata.
pub fn parse_header_metadata(
    raw: &str,
    playbook: &str,
) -> (Vec<String>, String, Vec<String>, Vec<String>, String) {
    let mut versions = Vec::new();
    let mut skill_level = String::new();
    let mut stack = Vec::new();
    let mut tags = Vec::new();
    let mut cleaned = Vec::new();
    let mut in_header = true;

    for line in raw.lines() {
        if in_header {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((key, rest)) = parse_metadata_kv(trimmed) {
                match key {
                    "versions" => {
                        versions = split_meta_csv(rest);
                    }
                    "skill-level" => {
                        let v = rest.trim().to_ascii_lowercase();
                        for lvl in ["beginner", "intermediate", "advanced"] {
                            if v.contains(lvl) {
                                skill_level = lvl.to_owned();
                                break;
                            }
                        }
                    }
                    "stack" => {
                        stack = split_meta_csv(rest);
                    }
                    "tags" => {
                        let raw_tags = split_meta_csv(rest);
                        tags = crate::playbooks::store::clean_tags(&raw_tags, playbook, 8);
                    }
                    _ => {}
                }
                continue;
            }
            in_header = false;
        }
        cleaned.push(line);
    }

    (
        versions,
        skill_level,
        stack,
        tags,
        cleaned.join("\n").trim().to_owned(),
    )
}

fn parse_metadata_kv(trimmed: &str) -> Option<(&'static str, &str)> {
    // Immediately stop on code fences or headings.
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") || trimmed.starts_with('#') {
        return None;
    }

    // Strip optional leading Markdown bullet marker (`- `, `* `, `• `).
    let without_bullet = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("• "))
        .map(str::trim_start)
        .unwrap_or(trimmed);

    // Strip optional leading emphasis (`**`, `__`, `*`).
    let candidate = without_bullet
        .strip_prefix("**")
        .or_else(|| without_bullet.strip_prefix("__"))
        .or_else(|| without_bullet.strip_prefix('*'))
        .unwrap_or(without_bullet)
        .trim_start();

    let (canonical, after_key) = if let Some(r) = strip_prefix_ci(candidate, "versions") {
        ("versions", r)
    } else if let Some(r) = strip_prefix_ci(candidate, "skill-level")
        .or_else(|| strip_prefix_ci(candidate, "skill level"))
    {
        ("skill-level", r)
    } else if let Some(r) = strip_prefix_ci(candidate, "stack") {
        ("stack", r)
    } else if let Some(r) = strip_prefix_ci(candidate, "tags") {
        ("tags", r)
    } else {
        return None;
    };

    // Allow optional closing emphasis either before or after the colon:
    // `**Tags:** foo`, `**Tags**: foo`, `- Tags: foo`, `* **Skill-Level:** advanced`.
    let before_colon = after_key
        .trim_start()
        .strip_prefix("**")
        .or_else(|| after_key.trim_start().strip_prefix("__"))
        .or_else(|| after_key.trim_start().strip_prefix('*'))
        .unwrap_or(after_key.trim_start())
        .trim_start();

    let after_colon = before_colon.strip_prefix(':')?;
    let cleaned_val = after_colon
        .trim_start()
        .strip_prefix("**")
        .or_else(|| after_colon.trim_start().strip_prefix("__"))
        .or_else(|| after_colon.trim_start().strip_prefix('*'))
        .unwrap_or(after_colon.trim_start())
        .trim()
        .trim_end_matches("**")
        .trim_end_matches("__")
        .trim();

    Some((canonical, cleaned_val))
}

fn strip_prefix_ci<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    if line.len() >= prefix.len()
        && line.is_char_boundary(prefix.len())
        && line[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&line[prefix.len()..])
    } else {
        None
    }
}

fn split_meta_csv(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_matches('*').trim_matches('_').trim();
    if matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "" | "none" | "keine" | "-" | "—" | "n/a"
    ) {
        return Vec::new();
    }
    trimmed
        .split(',')
        .map(|s| {
            s.trim()
                .trim_matches('`')
                .trim_matches('"')
                .trim_matches('*')
                .trim()
        })
        .filter(|s| {
            !s.is_empty()
                && !matches!(
                    s.to_ascii_lowercase().as_str(),
                    "none" | "keine" | "-" | "—" | "n/a"
                )
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_header_metadata_handles_markdown_formatting_and_preserves_body() {
        let raw = r#"
- **Versions:** Rust 1.89, Tokio 1.40
* **Skill-Level**: advanced
**Stack:** Axum, SQLite
- Tags: `backpressure`, `fts5`, `zero-copy`

## Core Essence
Here is an example YAML snippet that MUST NOT be deleted or parsed as header metadata:

```yaml
Versions: 9.9.9
Tags: fake-body-tag
Stack: ShouldStayInBody
Skill-Level: beginner
```

Tags: this body line must also remain intact.
"#;

        let (versions, skill, stack, tags, body) = parse_header_metadata(raw, "systems");
        assert_eq!(versions, vec!["Rust 1.89", "Tokio 1.40"]);
        assert_eq!(skill, "advanced");
        assert_eq!(stack, vec!["Axum", "SQLite"]);
        assert_eq!(tags, vec!["backpressure", "fts5", "zero-copy"]);

        assert!(body.starts_with("## Core Essence"));
        assert!(body.contains("Versions: 9.9.9"));
        assert!(body.contains("Tags: fake-body-tag"));
        assert!(body.contains("Stack: ShouldStayInBody"));
        assert!(body.contains("Skill-Level: beginner"));
        assert!(body.contains("Tags: this body line must also remain intact."));
    }

    #[test]
    fn parse_header_metadata_stops_at_leading_code_fence_and_handles_utf8() {
        let raw = "```toml\nVersions: 1.0\nTags: inside-fence\n```\nÜbersicht: bleibt erhalten\n";
        let (versions, skill, stack, tags, body) = parse_header_metadata(raw, "rust");
        assert!(versions.is_empty());
        assert!(skill.is_empty());
        assert!(stack.is_empty());
        assert!(tags.is_empty());
        assert!(body.contains("Versions: 1.0"));
        assert!(body.contains("Tags: inside-fence"));
        assert!(body.contains("Übersicht: bleibt erhalten"));
    }
}
