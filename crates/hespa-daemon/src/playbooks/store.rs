//! Portable Markdown storage, YAML frontmatter parser, `INDEX.md` generator,
//! queue manager, and atomic chapter-level SQLite FTS5 BM25 search for Playbooks.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use hespa_proto::{
    PlaybookCapabilities, PlaybookConfig, PlaybookGuideSummary, PlaybookObservationSummary,
    PlaybookSearchHit, PlaybookSourceKind, PlaybookSummary,
};
use rusqlite::{Connection, params};

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "in", "on", "at", "to", "for", "of", "with", "by",
    "from", "as", "is", "are", "was", "were", "be", "been", "being", "do", "does", "did", "how",
    "what", "when", "where", "why", "which", "who", "can", "could", "should", "would", "will", "i",
    "we", "you", "my", "our", "your", "it", "this", "that", "these", "those", "into", "about",
    "using", "use", "make", "get", "best", "way", "der", "die", "das", "ein", "eine", "einen",
    "einem", "einer", "und", "oder", "aber", "im", "am", "auf", "aus", "bei", "mit", "nach",
    "seit", "von", "zu", "zum", "zur", "für", "über", "wie", "was", "wann", "wo", "warum",
    "welche", "kann", "soll", "ich", "wir", "du", "mein", "ist", "sind", "war", "werden", "wird",
    "man", "es", "den", "dem", "des",
];

const BANNED_GENERIC_TAGS: &[&str] = &[
    "intro",
    "introduction",
    "setup",
    "tutorial",
    "video",
    "guide",
    "overview",
    "beginner",
    "intermediate",
    "advanced",
    "part-1",
    "part-2",
    "part-3",
    "tips",
    "tricks",
    "workflow",
    "basics",
    "general",
    "none",
];

/// Parsed observation document backed by `playbooks/<slug>/observations/<file>.md`.
#[derive(Debug, Clone)]
pub struct ObservationDoc {
    pub slug: String,
    pub path: PathBuf,
    pub title: String,
    pub creator: String,
    pub source_url: String,
    pub source_type: String,
    pub source_kind: PlaybookSourceKind,
    pub transcript_source: String,
    pub skill_level: String,
    pub published: String,
    pub ingested_at: String,
    pub duration: String,
    pub chapters_observed: usize,
    pub versions: Vec<String>,
    pub stack: Vec<String>,
    pub tags: Vec<String>,
    pub body: String,
}

impl ObservationDoc {
    pub fn to_summary(&self) -> PlaybookObservationSummary {
        let filename = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&self.slug);
        PlaybookObservationSummary {
            slug: self.slug.clone(),
            rel_path: format!("observations/{filename}"),
            title: self.title.clone(),
            creator: self.creator.clone(),
            source_url: self.source_url.clone(),
            source_type: self.source_type.clone(),
            source_kind: self.source_kind,
            transcript_source: self.transcript_source.clone(),
            skill_level: self.skill_level.clone(),
            duration: self.duration.clone(),
            ingested_at: self.ingested_at.clone(),
            versions: self.versions.clone(),
            stack: self.stack.clone(),
            tags: self.tags.clone(),
            chapters_observed: self.chapters_observed,
        }
    }
}

/// A single chapter block extracted from an observation Markdown body.
#[derive(Debug, Clone)]
pub struct ObservationChapter {
    pub index: String,
    pub title: String,
    pub time_range: String,
    pub body: String,
}

/// Resolves the Playbooks root directory (`HESPA_PLAYBOOKS_DIR` -> `cfg.dir` -> `<data_dir>/playbooks`).
pub fn resolve_playbooks_root(data_dir: &Path, cfg: &PlaybookConfig) -> PathBuf {
    if let Ok(env_dir) = std::env::var("HESPA_PLAYBOOKS_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return expand_tilde(trimmed);
        }
    }
    if let Some(dir) = cfg.dir.as_deref() {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return expand_tilde(trimmed);
        }
    }
    data_dir.join("playbooks")
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

/// Checks if a binary name is executable on the user's `PATH`.
pub fn binary_in_path(bin: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{bin}.exe"));
            if exe.is_file() {
                return true;
            }
        }
    }
    false
}

/// Auto-detects optional media CLI tools and configured LLM status.
pub fn detect_capabilities(playbooks_root: &Path, cfg: &PlaybookConfig) -> PlaybookCapabilities {
    PlaybookCapabilities {
        playbooks_dir: playbooks_root.to_string_lossy().into_owned(),
        yt_dlp: binary_in_path("yt-dlp"),
        ffmpeg: binary_in_path("ffmpeg"),
        whisper_cli: binary_in_path("whisper-cli") || binary_in_path("whisper"),
        pdftotext: binary_in_path("pdftotext"),
        pdftoppm: binary_in_path("pdftoppm"),
        unzip: binary_in_path("unzip"),
        llm_configured: cfg
            .llm
            .as_ref()
            .is_some_and(|l| !l.base_url.trim().is_empty() && !l.model.trim().is_empty()),
        llm_model: cfg.llm.as_ref().map(|l| l.model.clone()),
        llm_vision: cfg.llm.as_ref().is_some_and(|l| l.supports_vision),
    }
}

/// Validates and normalizes a Playbook slug (strict single-component kebab-case, zero path traversal).
pub fn sanitize_playbook_slug(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("playbook name cannot be empty".to_owned());
    }
    if trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(format!(
            "invalid playbook name `{trimmed}`: path separators and `..` are forbidden"
        ));
    }
    let slug = slugify(trimmed, 48);
    if slug.is_empty() || slug == "." || slug == ".." {
        return Err(format!("invalid playbook name `{trimmed}`"));
    }
    let candidate = PathBuf::from(&slug);
    let mut comps = candidate.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(slug),
        _ => Err(format!("invalid playbook name `{trimmed}`")),
    }
}

/// Converts arbitrary text into a safe ASCII lowercase kebab-case slug bounded to `max_len`.
pub fn slugify(raw: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_len));
    let mut prev_dash = false;
    for ch in raw.chars() {
        if out.len() >= max_len {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace() || ch == '.')
            && !prev_dash
            && !out.is_empty()
        {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Normalizes and deduplicates topic tags, filtering banned generic noise tags and the playbook slug itself.
pub fn clean_tags(raw_tags: &[String], playbook: &str, max_tags: usize) -> Vec<String> {
    let pb_slug = slugify(playbook, 40);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in raw_tags {
        let s = slugify(raw, 40);
        if s.is_empty()
            || s == pb_slug
            || BANNED_GENERIC_TAGS.contains(&s.as_str())
            || !seen.insert(s.clone())
        {
            continue;
        }
        out.push(s);
        if out.len() >= max_tags {
            break;
        }
    }
    out
}

/// Ensures `playbooks/<slug>/{observations,guides,queue.txt,PLAYBOOK.md}` exists cleanly.
pub fn ensure_playbook_dirs(root: &Path, raw_name: &str) -> Result<(String, PathBuf), String> {
    let slug = sanitize_playbook_slug(raw_name)?;
    let pb_dir = root.join(&slug);
    fs::create_dir_all(pb_dir.join("observations"))
        .map_err(|e| format!("failed creating playbook observations dir: {e}"))?;
    fs::create_dir_all(pb_dir.join("guides"))
        .map_err(|e| format!("failed creating playbook guides dir: {e}"))?;

    let queue_path = pb_dir.join("queue.txt");
    if !queue_path.exists() {
        let header = format!(
            "# Queue for Playbook \"{slug}\"\n\
             # One URL (web, YouTube, GitHub, podcast RSS, PDF) or local file/folder path per line.\n\
             # Lines starting with # are comments.\n"
        );
        fs::write(&queue_path, header)
            .map_err(|e| format!("failed initializing queue.txt: {e}"))?;
    }

    let pb_md = pb_dir.join("PLAYBOOK.md");
    if !pb_md.exists() {
        let starter = format!(
            "# Playbook: {slug}\n\n\
             *No sources synthesized yet. Ingest articles, PDFs, videos, audio, diagrams, codebases, or Hespa sessions with `hespa playbook ingest {slug} <source>` and run `hespa playbook synthesize {slug}`.*\n"
        );
        fs::write(&pb_md, starter).map_err(|e| format!("failed initializing PLAYBOOK.md: {e}"))?;
    }

    Ok((slug, pb_dir))
}

fn parse_yaml_list(val: &str) -> Vec<String> {
    let v = val.trim();
    if v.is_empty() {
        return Vec::new();
    }
    let inner = if v.starts_with('[') && v.ends_with(']') && v.len() >= 2 {
        &v[1..v.len() - 1]
    } else {
        v
    };
    inner
        .split(',')
        .map(|part| part.trim().trim_matches('"').trim_matches('\'').trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn yaml_escape(val: &str) -> String {
    val.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], " ")
        .trim()
        .to_owned()
}

pub fn yaml_list(items: &[String]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .map(|s| format!("\"{}\"", yaml_escape(&s)))
        .collect();
    format!("[{}]", parts.join(", "))
}

/// Parses an observation Markdown file with optional YAML frontmatter (`--- ... ---`).
pub fn parse_observation(md_path: &Path) -> Result<ObservationDoc, String> {
    let raw = fs::read_to_string(md_path)
        .map_err(|e| format!("failed reading {}: {e}", md_path.display()))?;
    let slug = md_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("observation")
        .to_owned();

    let mut meta: HashMap<String, String> = HashMap::new();
    let mut body = raw.as_str();

    if let Some(rest) = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))
        && let Some(end_idx) = rest.find("\n---")
    {
        let fm = &rest[..end_idx];
        let after = &rest[end_idx + 4..];
        body = after.trim_start_matches(['\r', '\n']);
        for line in fm.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim().trim_matches('"').trim_matches('\'').to_owned();
                meta.insert(key, val);
            }
        }
    }

    let source_type = meta
        .get("source_type")
        .cloned()
        .unwrap_or_else(|| "unknown".to_owned());
    let source_kind = meta
        .get("source_kind")
        .map(|s| PlaybookSourceKind::from_source_type(s))
        .unwrap_or_else(|| PlaybookSourceKind::from_source_type(&source_type));
    let chapters_observed = meta
        .get("chapters_observed")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or_else(|| split_observation_chapters(body).len().max(1));

    Ok(ObservationDoc {
        slug: slug.clone(),
        path: md_path.to_path_buf(),
        title: meta.get("title").cloned().unwrap_or(slug),
        creator: meta
            .get("creator")
            .cloned()
            .unwrap_or_else(|| "Unknown".to_owned()),
        source_url: meta.get("source_url").cloned().unwrap_or_default(),
        source_type,
        source_kind,
        transcript_source: meta
            .get("transcript_source")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| "none".to_owned()),
        skill_level: meta
            .get("skill_level")
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default(),
        published: meta.get("published").cloned().unwrap_or_default(),
        ingested_at: meta.get("ingested_at").cloned().unwrap_or_default(),
        duration: meta.get("duration").cloned().unwrap_or_default(),
        chapters_observed,
        versions: meta
            .get("versions")
            .map(|v| parse_yaml_list(v))
            .unwrap_or_default(),
        stack: meta
            .get("stack")
            .map(|v| parse_yaml_list(v))
            .unwrap_or_default(),
        tags: meta
            .get("tags")
            .map(|v| {
                parse_yaml_list(v)
                    .into_iter()
                    .map(|t| t.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default(),
        body: body.trim().to_owned(),
    })
}

/// Extracts the executive summary header sitting above full chapter observations.
pub fn extract_executive_header(body: &str, max_chars: usize) -> String {
    let mut split_at: Option<usize> = None;
    let mut offset = 0usize;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("## full chapter-by-chapter deep observations")
            || lower.starts_with("## vollständige kapitelweise tiefen-beobachtung")
        {
            if offset >= 120 {
                split_at = Some(offset);
            }
            break;
        }
        if split_at.is_none()
            && offset >= 120
            && (trimmed.starts_with("### Chapter ") || trimmed.starts_with("### Kapitel "))
        {
            split_at = Some(offset);
            break;
        }
        offset = offset.saturating_add(line.len());
    }

    let slice = match split_at {
        Some(idx) => body[..idx].trim(),
        None => body.trim(),
    };
    truncate_chars(slice, max_chars)
}

/// Splits an observation Markdown body into individual chapters (`### Chapter N:` / `### Kapitel N:`).
pub fn split_observation_chapters(body: &str) -> Vec<ObservationChapter> {
    let mut markers: Vec<(usize, String, String)> = Vec::new();
    let mut offset = 0usize;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("### Chapter ")
            .or_else(|| trimmed.strip_prefix("### Kapitel "));
        if let Some(after) = rest
            && let Some((idx_raw, title_raw)) = after.split_once(':')
        {
            let idx_clean = idx_raw.trim();
            if !idx_clean.is_empty() && idx_clean.chars().all(|c| c.is_ascii_digit()) {
                markers.push((offset, idx_clean.to_owned(), title_raw.trim().to_owned()));
            }
        }
        offset = offset.saturating_add(line.len());
    }

    if markers.is_empty() {
        let clean = body.trim();
        if clean.is_empty() {
            return Vec::new();
        }
        return vec![ObservationChapter {
            index: "1".to_owned(),
            title: "Full Observation".to_owned(),
            time_range: String::new(),
            body: clean.to_owned(),
        }];
    }

    let mut chapters = Vec::with_capacity(markers.len());
    for i in 0..markers.len() {
        let (start, ref idx, ref raw_title) = markers[i];
        let end = if i + 1 < markers.len() {
            markers[i + 1].0
        } else {
            body.len()
        };
        let chunk = body[start..end]
            .trim()
            .trim_end_matches("---")
            .trim()
            .to_owned();
        let (title, time_range) = split_title_and_time_range(raw_title);
        chapters.push(ObservationChapter {
            index: idx.clone(),
            title,
            time_range,
            body: chunk,
        });
    }
    chapters
}

fn split_title_and_time_range(raw_title: &str) -> (String, String) {
    if let Some(open) = raw_title.rfind('(')
        && raw_title.ends_with(')')
    {
        let inner = raw_title[open + 1..raw_title.len() - 1]
            .trim()
            .trim_matches('`')
            .trim();
        if (inner.contains('–') || inner.contains('-'))
            && inner
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, ':' | '–' | '-' | ' '))
        {
            return (raw_title[..open].trim().to_owned(), inner.to_owned());
        }
    }
    (raw_title.to_owned(), String::new())
}

/// Lists all observations inside `<pb_dir>/observations/*.md`, newest first.
pub fn list_observations(pb_dir: &Path) -> Vec<ObservationDoc> {
    let obs_dir = pb_dir.join("observations");
    let Ok(entries) = fs::read_dir(&obs_dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            && let Ok(doc) = parse_observation(&path)
        {
            items.push(doc);
        }
    }
    items.sort_by(|a, b| {
        let ka = if a.ingested_at.is_empty() {
            &a.slug
        } else {
            &a.ingested_at
        };
        let kb = if b.ingested_at.is_empty() {
            &b.slug
        } else {
            &b.ingested_at
        };
        kb.cmp(ka)
    });
    items
}

/// Lists all emergent guides inside `<pb_dir>/guides/*.md`.
pub fn list_guides(pb_dir: &Path) -> Vec<PlaybookGuideSummary> {
    let guides_dir = pb_dir.join("guides");
    let Ok(entries) = fs::read_dir(&guides_dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file()
            || !path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let slug = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("guide")
            .to_owned();
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("guide.md")
            .to_owned();
        let title = fs::read_to_string(&path)
            .ok()
            .and_then(|c| {
                c.lines()
                    .find(|l| l.trim_start().starts_with("# "))
                    .map(|l| l.trim_start().trim_start_matches("# ").trim().to_owned())
            })
            .unwrap_or_else(|| format!("Guide: {slug}"));
        let updated_at = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(Utc::now);
        items.push(PlaybookGuideSummary {
            slug,
            rel_path: format!("guides/{filename}"),
            title,
            updated_at,
        });
    }
    items.sort_by(|a, b| a.slug.cmp(&b.slug));
    items
}

/// Returns all non-empty non-comment pending targets in `queue.txt`.
pub fn pending_queue_items(pb_dir: &Path) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(pb_dir.join("queue.txt")) else {
        return Vec::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// Appends new unique targets to `queue.txt`. Returns the number of lines added.
pub fn add_queue_items(root: &Path, raw_name: &str, targets: &[String]) -> Result<usize, String> {
    let (_slug, pb_dir) = ensure_playbook_dirs(root, raw_name)?;
    let queue_path = pb_dir.join("queue.txt");
    let existing_raw = fs::read_to_string(&queue_path).unwrap_or_default();
    let existing: HashSet<String> = existing_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();

    let mut to_add = Vec::new();
    for raw_target in targets {
        let t = raw_target.trim();
        if t.is_empty() || t.starts_with('#') || existing.contains(t) {
            continue;
        }
        to_add.push(t.to_owned());
    }
    if to_add.is_empty() {
        return Ok(0);
    }

    let mut updated = existing_raw;
    if !updated.ends_with('\n') && !updated.is_empty() {
        updated.push('\n');
    }
    for line in &to_add {
        updated.push_str(line);
        updated.push('\n');
    }
    fs::write(&queue_path, updated).map_err(|e| format!("failed writing queue.txt: {e}"))?;
    Ok(to_add.len())
}

/// Marks a processed target as `# DONE [YYYY-MM-DD]: <target>` in `queue.txt`.
pub fn mark_queue_done(pb_dir: &Path, target: &str) -> Result<(), String> {
    let queue_path = pb_dir.join("queue.txt");
    let Ok(raw) = fs::read_to_string(&queue_path) else {
        return Ok(());
    };
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let mut replaced = false;
    let mut lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        if !replaced && line.trim() == target.trim() {
            lines.push(format!("# DONE [{today}]: {}", target.trim()));
            replaced = true;
        } else {
            lines.push(line.to_owned());
        }
    }
    if replaced {
        let mut out = lines.join("\n");
        out.push('\n');
        fs::write(&queue_path, out).map_err(|e| format!("failed updating queue.txt: {e}"))?;
    }
    Ok(())
}

/// Lists all Playbooks under `root`.
pub fn list_playbooks(root: &Path) -> Result<Vec<PlaybookSummary>, String> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let entries = fs::read_dir(root)
        .map_err(|e| format!("failed listing playbooks dir {}: {e}", root.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if let Ok(summary) = summarize_playbook(&path, name) {
            out.push(summary);
        }
    }
    out.sort_by(|a, b| a.slug.cmp(&b.slug));
    Ok(out)
}

fn summarize_playbook(pb_dir: &Path, slug: &str) -> Result<PlaybookSummary, String> {
    let obs = list_observations(pb_dir);
    let guides = list_guides(pb_dir);
    let queue_pending = pending_queue_items(pb_dir).len();

    let mut tag_counts: HashMap<String, usize> = HashMap::new();
    for o in &obs {
        let uniq: HashSet<&String> = o.tags.iter().collect();
        for t in uniq {
            *tag_counts.entry(t.clone()).or_insert(0) += 1;
        }
    }
    let mut top_tags: Vec<(String, usize)> = tag_counts.into_iter().collect();
    top_tags.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top_tags.truncate(12);

    let updated_at = fs::metadata(pb_dir.join("PLAYBOOK.md"))
        .or_else(|_| fs::metadata(pb_dir))
        .ok()
        .and_then(|m| m.modified().ok())
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(Utc::now);

    Ok(PlaybookSummary {
        slug: slug.to_owned(),
        observation_count: obs.len(),
        guide_count: guides.len(),
        queue_pending,
        top_tags,
        updated_at,
    })
}

/// Full structured detail of a single Playbook (handbook, guides, observations, queue).
#[allow(clippy::type_complexity)]
pub fn get_playbook_detail(
    root: &Path,
    raw_name: &str,
) -> Result<
    (
        PlaybookSummary,
        String,
        Vec<PlaybookGuideSummary>,
        Vec<PlaybookObservationSummary>,
        Vec<String>,
    ),
    String,
> {
    let slug = sanitize_playbook_slug(raw_name)?;
    let pb_dir = root.join(&slug);
    if !pb_dir.is_dir() {
        return Err(format!("playbook `{slug}` does not exist"));
    }
    let summary = summarize_playbook(&pb_dir, &slug)?;
    let handbook_md = fs::read_to_string(pb_dir.join("PLAYBOOK.md")).unwrap_or_default();
    let guides = list_guides(&pb_dir);
    let observations = list_observations(&pb_dir)
        .into_iter()
        .map(|o| o.to_summary())
        .collect();
    let queue_lines = fs::read_to_string(pb_dir.join("queue.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();

    Ok((summary, handbook_md, guides, observations, queue_lines))
}

/// Safely reads a document inside a Playbook (`PLAYBOOK.md`, `INDEX.md`, `queue.txt`, `guides/*.md`, `observations/*.md`).
pub fn read_playbook_doc(root: &Path, raw_name: &str, rel_path: &str) -> Result<String, String> {
    let slug = sanitize_playbook_slug(raw_name)?;
    let pb_dir = root.join(&slug);
    if !pb_dir.is_dir() {
        return Err(format!("playbook `{slug}` does not exist"));
    }

    let clean = rel_path.trim().trim_start_matches('/');
    if clean.is_empty() || clean.contains('\0') || clean.contains("..") || clean.contains('\\') {
        return Err(format!("invalid playbook document path `{rel_path}`"));
    }

    let allowed = clean == "PLAYBOOK.md"
        || clean == "INDEX.md"
        || clean == "queue.txt"
        || (clean.starts_with("guides/")
            && clean.ends_with(".md")
            && clean.matches('/').count() == 1)
        || (clean.starts_with("observations/")
            && clean.ends_with(".md")
            && clean.matches('/').count() == 1);

    if !allowed {
        return Err(format!(
            "unsupported playbook path `{rel_path}` (allowed: PLAYBOOK.md, INDEX.md, queue.txt, guides/*.md, observations/*.md)"
        ));
    }

    let full = pb_dir.join(clean);
    fs::read_to_string(&full).map_err(|e| format!("failed reading `{clean}` in `{slug}`: {e}"))
}

/// Rebuilds `INDEX.md` and atomically replaces `<root>/.cache/<slug>.sqlite` with doc + chapter FTS5 tables.
pub fn rebuild_index_and_fts(root: &Path, raw_name: &str) -> Result<(usize, usize), String> {
    let (slug, pb_dir) = ensure_playbook_dirs(root, raw_name)?;
    let obs = list_observations(&pb_dir);
    let guides = list_guides(&pb_dir);

    let mut tag_counts: HashMap<String, usize> = HashMap::new();
    for o in &obs {
        let uniq: HashSet<&String> = o.tags.iter().collect();
        for t in uniq {
            *tag_counts.entry(t.clone()).or_insert(0) += 1;
        }
    }
    let mut sorted_tags: Vec<(String, usize)> = tag_counts.into_iter().collect();
    sorted_tags.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut lines: Vec<String> = vec![
        format!("# INDEX — Playbook: {slug}"),
        String::new(),
        format!(
            "*Updated: {} · Observations: **{}** · Emergent Guides: **{}***",
            Utc::now().format("%Y-%m-%d %H:%M UTC"),
            obs.len(),
            guides.len()
        ),
        String::new(),
        "- **Master Handbook:** [PLAYBOOK.md](PLAYBOOK.md)".to_owned(),
        format!("- **Fast Search:** `hespa playbook search {slug} \"<query>\" --context`"),
        format!("- **Expert Consult:** `hespa playbook consult {slug} \"<question>\"`"),
        String::new(),
    ];

    if !guides.is_empty() {
        lines.push("## Emergent Guides (`guides/`)".to_owned());
        lines.push(String::new());
        for g in &guides {
            lines.push(format!("- [{}]({})", g.slug, g.rel_path));
        }
        lines.push(String::new());
    }

    if !sorted_tags.is_empty() {
        lines.push("## Emergent Topic Tags".to_owned());
        lines.push(String::new());
        let top = sorted_tags
            .iter()
            .take(40)
            .map(|(t, c)| format!("`{t}` ({c})"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(top);
        lines.push(String::new());
    }

    lines.push("## Deep Observations (`observations/`)".to_owned());
    lines.push(String::new());
    if obs.is_empty() {
        lines.push("*(No observations yet.)*".to_owned());
    } else {
        lines.push(
            "| Source | Kind | Creator | Duration | Skill | Stack / Versions | Tags |".to_owned(),
        );
        lines.push("|---|---|---|---|---|---|---|".to_owned());
        for o in &obs {
            let fname = o
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&o.slug);
            let safe_title = o.title.replace('|', "\\|");
            let safe_creator = o.creator.replace('|', "\\|");
            let mut stack_ver: Vec<String> = o.stack.clone();
            for v in &o.versions {
                if !stack_ver.contains(v) {
                    stack_ver.push(v.clone());
                }
            }
            let ver_s = if stack_ver.is_empty() {
                "—".to_owned()
            } else {
                stack_ver
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let tags_s = o
                .tags
                .iter()
                .take(6)
                .map(|t| format!("`{t}`"))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!(
                "| [{safe_title}](observations/{fname}) | `{}` | {safe_creator} | {} | {} | {ver_s} | {tags_s} |",
                o.source_kind.as_str(),
                if o.duration.is_empty() { "—" } else { &o.duration },
                if o.skill_level.is_empty() { "—" } else { &o.skill_level },
            ));
        }
    }

    fs::write(pb_dir.join("INDEX.md"), format!("{}\n", lines.join("\n")))
        .map_err(|e| format!("failed writing INDEX.md: {e}"))?;

    // Atomic SQLite FTS5 rebuild
    let cache_dir = root.join(".cache");
    fs::create_dir_all(&cache_dir).map_err(|e| format!("failed creating .cache dir: {e}"))?;
    let db_path = cache_dir.join(format!("{slug}.sqlite"));
    let tmp_db = cache_dir.join(format!(
        "{slug}.sqlite.tmp.{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));

    let build_res: Result<(), String> = (|| {
        let conn = Connection::open(&tmp_db)
            .map_err(|e| format!("failed creating playbook FTS db: {e}"))?;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE docs USING fts5(
                kind, slug, rel_path, title, tags, body,
                tokenize='unicode61'
            );
            CREATE VIRTUAL TABLE chapter_docs USING fts5(
                slug, rel_path, obs_title, chapter_index, chapter_title, time_range,
                tags, versions, stack, skill_level, body,
                tokenize='unicode61'
            );",
        )
        .map_err(|e| format!("failed initializing FTS tables: {e}"))?;

        let pb_file = pb_dir.join("PLAYBOOK.md");
        if let Ok(content) = fs::read_to_string(&pb_file) {
            conn.execute(
                "INSERT INTO docs VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    "playbook",
                    "PLAYBOOK",
                    "PLAYBOOK.md",
                    format!("Playbook: {slug}"),
                    "",
                    content
                ],
            )
            .map_err(|e| format!("failed indexing PLAYBOOK.md: {e}"))?;
        }

        for g in &guides {
            if let Ok(content) = fs::read_to_string(pb_dir.join(&g.rel_path)) {
                conn.execute(
                    "INSERT INTO docs VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params!["guide", g.slug, g.rel_path, g.title, g.slug, content],
                )
                .map_err(|e| format!("failed indexing guide {}: {e}", g.slug))?;
            }
        }

        for o in &obs {
            let fname = o
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&o.slug);
            let rel_path = format!("observations/{fname}");
            let tags_str = o.tags.join(" ");
            let ver_str = o.versions.join(", ");
            let stack_str = o.stack.join(", ");

            conn.execute(
                "INSERT INTO docs VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params!["observation", o.slug, rel_path, o.title, tags_str, o.body],
            )
            .map_err(|e| format!("failed indexing observation {}: {e}", o.slug))?;

            for ch in split_observation_chapters(&o.body) {
                conn.execute(
                    "INSERT INTO chapter_docs VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        o.slug,
                        rel_path,
                        o.title,
                        ch.index,
                        ch.title,
                        ch.time_range,
                        tags_str,
                        ver_str,
                        stack_str,
                        o.skill_level,
                        ch.body,
                    ],
                )
                .map_err(|e| format!("failed indexing chapter {} of {}: {e}", ch.index, o.slug))?;
            }
        }
        Ok(())
    })();

    if let Err(err) = build_res {
        let _ = fs::remove_file(&tmp_db);
        return Err(err);
    }

    fs::rename(&tmp_db, &db_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_db);
        format!("failed swapping playbook FTS db: {e}")
    })?;

    Ok((obs.len(), guides.len()))
}

fn ensure_fts_db(root: &Path, slug: &str) -> Result<PathBuf, String> {
    let pb_dir = root.join(slug);
    if !pb_dir.is_dir() {
        return Err(format!("playbook `{slug}` does not exist"));
    }
    let db_path = root.join(".cache").join(format!("{slug}.sqlite"));
    let needs_rebuild = if !db_path.is_file() {
        true
    } else {
        // Auto-rebuild if PLAYBOOK.md or observations/ was modified more recently than the FTS cache.
        let db_mtime = fs::metadata(&db_path).and_then(|m| m.modified()).ok();
        let dir_newer = newest_mtime(&pb_dir)
            .zip(db_mtime)
            .is_some_and(|(d, c)| d > c);
        if dir_newer {
            true
        } else {
            // Also verify `chapter_docs` exists (upgrades legacy caches transparently).
            Connection::open(&db_path)
                .ok()
                .and_then(|c| {
                    c.query_row(
                        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='chapter_docs'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .ok()
                })
                .is_none()
        }
    };

    if needs_rebuild {
        rebuild_index_and_fts(root, slug)?;
    }
    Ok(db_path)
}

fn newest_mtime(pb_dir: &Path) -> Option<std::time::SystemTime> {
    let mut latest = fs::metadata(pb_dir.join("PLAYBOOK.md"))
        .and_then(|m| m.modified())
        .ok();
    for sub in ["observations", "guides"] {
        if let Ok(entries) = fs::read_dir(pb_dir.join(sub)) {
            for e in entries.flatten() {
                if let Ok(mt) = e.metadata().and_then(|m| m.modified()) {
                    latest = Some(match latest {
                        Some(cur) if cur >= mt => cur,
                        _ => mt,
                    });
                }
            }
        }
    }
    latest
}

fn tokenize_query(query: &str, drop_stopwords: bool) -> Vec<String> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|tok| {
            tok.chars()
                .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .collect();
    if drop_stopwords {
        let filtered: Vec<String> = tokens
            .iter()
            .filter(|t| {
                let lower = t.to_ascii_lowercase();
                t.len() >= 2 && !STOPWORDS.contains(&lower.as_str())
            })
            .cloned()
            .collect();
        if !filtered.is_empty() {
            return filtered;
        }
    }
    tokens
}

fn query_chapters_fts(
    conn: &Connection,
    fts_expr: &str,
    limit: usize,
    include_body: bool,
) -> Vec<PlaybookSearchHit> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT slug, rel_path, obs_title, chapter_index, chapter_title, time_range,
                tags, versions, stack, skill_level,
                snippet(chapter_docs, 10, '>>>', '<<<', ' … ', 28) AS snip,
                body,
                bm25(chapter_docs) AS score
         FROM chapter_docs
         WHERE chapter_docs MATCH ?1
         ORDER BY score
         LIMIT ?2",
    ) else {
        return Vec::new();
    };

    let Ok(rows) = stmt.query_map(params![fts_expr, limit as i64], |r| {
        let slug: String = r.get(0)?;
        let rel_path: String = r.get(1)?;
        let obs_title: String = r.get(2)?;
        let chapter_index: String = r.get(3)?;
        let chapter_title: String = r.get(4)?;
        let time_range: String = r.get(5)?;
        let tags: String = r.get(6)?;
        let versions: String = r.get(7)?;
        let stack: String = r.get(8)?;
        let skill_level: String = r.get(9)?;
        let snippet: String = r.get(10)?;
        let body: String = r.get(11)?;
        let score: f64 = r.get(12)?;
        let title = if !chapter_title.is_empty() && chapter_title != "Full Observation" {
            format!("{obs_title} — Ch.{chapter_index}: {chapter_title}")
        } else {
            obs_title.clone()
        };
        Ok(PlaybookSearchHit {
            kind: "observation".to_owned(),
            slug,
            rel_path,
            title,
            obs_title,
            chapter_index,
            chapter_title,
            time_range,
            tags,
            versions,
            stack,
            skill_level,
            snippet,
            body: if include_body { Some(body) } else { None },
            score,
        })
    }) else {
        return Vec::new();
    };

    rows.flatten().collect()
}

/// Retrieves top matching individual craft chapters via SQLite FTS5 BM25 (strict AND, then OR supplement).
pub fn search_chapters(
    root: &Path,
    raw_name: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<PlaybookSearchHit>, String> {
    let slug = sanitize_playbook_slug(raw_name)?;
    let db_path = ensure_fts_db(root, &slug)?;
    let tokens = tokenize_query(query, true);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    let conn =
        Connection::open(&db_path).map_err(|e| format!("failed opening playbook FTS db: {e}"))?;
    let and_expr = tokens
        .iter()
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut hits = query_chapters_fts(&conn, &and_expr, limit, true);

    if hits.len() < limit.min(3) && tokens.len() > 1 {
        let mut seen: HashSet<(String, String)> = hits
            .iter()
            .map(|h| (h.slug.clone(), h.chapter_index.clone()))
            .collect();
        let or_expr = tokens
            .iter()
            .map(|t| format!("\"{}\"*", t.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR ");
        for extra in query_chapters_fts(&conn, &or_expr, limit.saturating_mul(2), true) {
            let key = (extra.slug.clone(), extra.chapter_index.clone());
            if seen.insert(key) {
                hits.push(extra);
                if hits.len() >= limit {
                    break;
                }
            }
        }
    }
    hits.truncate(limit);
    Ok(hits)
}

/// Searches `PLAYBOOK.md`, emergent `guides/`, and chapter-level `observations/` via FTS5 BM25.
/// When `context = true`, returns full matching chapter bodies for coding-agent consumption.
pub fn search_playbook(
    root: &Path,
    raw_name: &str,
    query: &str,
    limit: usize,
    context: bool,
) -> Result<Vec<PlaybookSearchHit>, String> {
    let slug = sanitize_playbook_slug(raw_name)?;
    let limit = limit.clamp(1, 50);
    let db_path = ensure_fts_db(root, &slug)?;

    if context {
        let ch_hits = search_chapters(root, &slug, query, limit)?;
        if !ch_hits.is_empty() {
            return Ok(ch_hits);
        }
    }

    let tokens = tokenize_query(query, false);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let fts_expr = tokens
        .iter()
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" AND ");

    let conn =
        Connection::open(&db_path).map_err(|e| format!("failed opening playbook FTS db: {e}"))?;
    let mut results: Vec<PlaybookSearchHit> = Vec::new();

    // 1. Master PLAYBOOK.md & emergent guides
    if let Ok(mut stmt) = conn.prepare(
        "SELECT kind, rel_path, title, tags,
                snippet(docs, 5, '>>>', '<<<', ' … ', 28) AS snip,
                bm25(docs) AS score,
                body, slug
         FROM docs
         WHERE docs MATCH ?1 AND kind IN ('playbook', 'guide')
         ORDER BY score
         LIMIT ?2",
    ) && let Ok(rows) = stmt.query_map(params![fts_expr, limit as i64], |r| {
        let kind: String = r.get(0)?;
        let rel_path: String = r.get(1)?;
        let title: String = r.get(2)?;
        let tags: String = r.get(3)?;
        let snippet: String = r.get(4)?;
        let score: f64 = r.get(5)?;
        let body: String = r.get(6)?;
        let doc_slug: String = r.get(7)?;
        Ok(PlaybookSearchHit {
            kind,
            slug: doc_slug,
            rel_path,
            title: title.clone(),
            obs_title: title,
            chapter_index: String::new(),
            chapter_title: String::new(),
            time_range: String::new(),
            tags,
            versions: String::new(),
            stack: String::new(),
            skill_level: String::new(),
            snippet,
            body: if context { Some(body) } else { None },
            score,
        })
    }) {
        results.extend(rows.flatten());
    }

    // 2. Chapter-precision observation hits
    results.extend(query_chapters_fts(&conn, &fts_expr, limit, context));

    // 3. Relaxed OR fallback on chapters if strict AND returned nothing
    if results.is_empty() && tokens.len() > 1 {
        for mut ch in search_chapters(root, &slug, query, limit)? {
            if !context {
                ch.body = None;
            }
            results.push(ch);
        }
    }

    results.sort_by(|a, b| a.score.total_cmp(&b.score));
    results.truncate(limit);
    Ok(results)
}

/// Parameters for writing a portable Markdown observation file with YAML frontmatter.
#[derive(Debug, Clone)]
pub struct ObservationWriteSpec<'a> {
    pub title: &'a str,
    pub creator: &'a str,
    pub source_url: &'a str,
    pub source_type: &'a str,
    pub source_kind: PlaybookSourceKind,
    pub transcript_source: &'a str,
    pub skill_level: &'a str,
    pub published: &'a str,
    pub duration: &'a str,
    pub chapters_observed: usize,
    pub versions: &'a [String],
    pub stack: &'a [String],
    pub tags: &'a [String],
    pub header_md: &'a str,
    pub body_md: &'a str,
}

/// Writes an observation Markdown document with canonical YAML frontmatter.
pub fn write_observation_file(
    out_path: &Path,
    spec: &ObservationWriteSpec<'_>,
) -> Result<(), String> {
    let now_str = Utc::now().format("%Y-%m-%d %H:%M").to_string();
    let mut parts: Vec<String> = vec![
        "---".to_owned(),
        format!("title: \"{}\"", yaml_escape(spec.title)),
        format!("creator: \"{}\"", yaml_escape(spec.creator)),
        format!("source_url: \"{}\"", yaml_escape(spec.source_url)),
        format!("source_type: \"{}\"", yaml_escape(spec.source_type)),
        format!("source_kind: \"{}\"", spec.source_kind.as_str()),
        format!(
            "transcript_source: \"{}\"",
            yaml_escape(spec.transcript_source)
        ),
        format!("skill_level: \"{}\"", yaml_escape(spec.skill_level)),
        format!("published: \"{}\"", yaml_escape(spec.published)),
        format!("ingested_at: \"{now_str}\""),
        format!("duration: \"{}\"", yaml_escape(spec.duration)),
        format!("chapters_observed: {}", spec.chapters_observed.max(1)),
        format!("versions: {}", yaml_list(spec.versions)),
        format!("stack: {}", yaml_list(spec.stack)),
        format!("tags: {}", yaml_list(spec.tags)),
        "---".to_owned(),
        String::new(),
        format!("# {}", spec.title),
        String::new(),
        format!("- **Creator:** {}", spec.creator),
        format!("- **Source:** {}", spec.source_url),
        format!(
            "- **Kind:** `{}` (`{}`)",
            spec.source_kind.as_str(),
            spec.source_type
        ),
        format!(
            "- **Skill Level:** `{}`",
            if spec.skill_level.is_empty() {
                "unspecified"
            } else {
                spec.skill_level
            }
        ),
    ];

    if !spec.stack.is_empty() || !spec.versions.is_empty() {
        let mut combined = spec.stack.to_vec();
        for v in spec.versions {
            if !combined.contains(v) {
                combined.push(v.clone());
            }
        }
        parts.push(format!("- **Stack / Versions:** {}", combined.join(", ")));
    }
    if !spec.tags.is_empty() {
        let tags_line = spec
            .tags
            .iter()
            .map(|t| format!("`{t}`"))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("- **Tags:** {tags_line}"));
    }
    parts.push(String::new());

    if !spec.header_md.trim().is_empty() {
        parts.push(spec.header_md.trim().to_owned());
        parts.push(String::new());
    }
    if !spec.body_md.trim().is_empty() {
        parts.push(spec.body_md.trim().to_owned());
        parts.push(String::new());
    }

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed creating parent dir: {e}"))?;
    }
    fs::write(out_path, parts.join("\n"))
        .map_err(|e| format!("failed writing {}: {e}", out_path.display()))
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_sanitization_blocks_path_traversal() {
        assert_eq!(sanitize_playbook_slug("Rust Async").unwrap(), "rust-async");
        assert!(sanitize_playbook_slug("../secrets").is_err());
        assert!(sanitize_playbook_slug("a/b").is_err());
        assert!(sanitize_playbook_slug("   ").is_err());
    }

    #[test]
    fn observation_parse_chapter_split_and_fts5_bm25_work_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (slug, pb_dir) = ensure_playbook_dirs(root, "rust").unwrap();
        assert_eq!(slug, "rust");

        let obs_path = pb_dir.join("observations").join("tokio-patterns.md");
        write_observation_file(
            &obs_path,
            &ObservationWriteSpec {
                title: "Tokio Concurrency Patterns",
                creator: "Systems Conf",
                source_url: "https://example.com/tokio",
                source_type: "web",
                source_kind: PlaybookSourceKind::WebArticle,
                transcript_source: "html",
                skill_level: "advanced",
                published: "2026-01-10",
                duration: "42:10",
                chapters_observed: 2,
                versions: &["Tokio 1.40".to_owned()],
                stack: &["Rust 1.89".to_owned(), "Tokio".to_owned()],
                tags: &["async-locks".to_owned(), "backpressure".to_owned()],
                header_md: "## Core Essence\nNever hold a std::sync::Mutex across an await point.",
                body_md: "## Full Chapter-by-Chapter Deep Observations\n\n\
### Chapter 1: Avoiding Mutex Across Await (`00:00 – 12:30`)\n\
Drop synchronous MutexGuard before `.await` to prevent deadlocks on multi-threaded executors.\n\n---\n\n\
### Chapter 2: Bounded Channels for Backpressure (`12:30 – 28:00`)\n\
Use `tokio::sync::mpsc::channel(256)` instead of unbounded channels to bound memory growth.\n",
            },
        )
        .unwrap();

        let (obs_n, guide_n) = rebuild_index_and_fts(root, "rust").unwrap();
        assert_eq!(obs_n, 1);
        assert_eq!(guide_n, 0);
        assert!(pb_dir.join("INDEX.md").is_file());

        // Chapter-level search with context=true ranks exact AND chapter #1 with full body + time range
        let hits = search_playbook(root, "rust", "bounded channels backpressure", 5, true).unwrap();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].chapter_index, "2");
        assert_eq!(hits[0].time_range, "12:30 – 28:00");
        assert!(
            hits[0]
                .body
                .as_deref()
                .unwrap()
                .contains("mpsc::channel(256)")
        );

        // Relaxed OR search finds match even with an extra unmatched word
        let relaxed = search_chapters(root, "rust", "deadlocks nonexistentword", 5).unwrap();
        assert_eq!(relaxed.len(), 1);
        assert_eq!(relaxed[0].chapter_index, "1");

        // Safe doc reader rejects traversal
        assert!(read_playbook_doc(root, "rust", "../etc/passwd").is_err());
        assert!(read_playbook_doc(root, "rust", "PLAYBOOK.md").is_ok());

        // Queue operations are idempotent
        assert_eq!(
            add_queue_items(root, "rust", &["https://example.com/a".to_owned()]).unwrap(),
            1
        );
        assert_eq!(
            add_queue_items(root, "rust", &["https://example.com/a".to_owned()]).unwrap(),
            0
        );
        assert_eq!(pending_queue_items(&pb_dir).len(), 1);
        mark_queue_done(&pb_dir, "https://example.com/a").unwrap();
        assert!(pending_queue_items(&pb_dir).is_empty());
    }
}
