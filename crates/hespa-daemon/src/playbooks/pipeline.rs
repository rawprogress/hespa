//! End-to-end Playbooks workflows: multi-media ingest, batch queue runner,
//! two-tier synthesis (`PLAYBOOK.md` + emergent `guides/*.md`), grounded `consult`,
//! and direct self-learning `contribute_observation`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hespa_proto::{PlaybookIngestProgress, PlaybookSearchHit, PlaybookSourceKind};
use uuid::Uuid;

use crate::db::Store;
use crate::playbooks::llm::PlaybookBackend;
use crate::playbooks::prompts::{
    build_consult_prompt, build_executive_header_prompt, build_segment_observation_turn,
    build_shared_prefix, build_single_pass_prompt, build_synthesize_guide_prompt,
    build_synthesize_playbook_prompt, parse_header_metadata, system_observer,
};
use crate::playbooks::sources::{SourceNormalizeOptions, normalize_source};
use crate::playbooks::store::{
    ObservationDoc, ObservationWriteSpec, clean_tags, ensure_playbook_dirs,
    extract_executive_header, list_observations, mark_queue_done, pending_queue_items,
    rebuild_index_and_fts, sanitize_playbook_slug, search_chapters, slugify,
    split_observation_chapters, truncate_chars, write_observation_file,
};

/// Callback invoked at every stage / chapter of a Playbook job for live UI streaming.
pub type ProgressCallback = Arc<dyn Fn(PlaybookIngestProgress) + Send + Sync>;

/// Options for ingesting a source into a Playbook.
#[derive(Debug, Clone)]
pub struct IngestOptions {
    pub lang: String,
    pub vision_enabled: bool,
    pub text_only: bool,
    pub max_frames_per_chapter: u32,
    pub max_frame_width: u32,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self {
            lang: "en".to_owned(),
            vision_enabled: false,
            text_only: false,
            max_frames_per_chapter: 8,
            max_frame_width: 1280,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit(
    cb: Option<&ProgressCallback>,
    job_id: Uuid,
    playbook: &str,
    target: &str,
    source_kind: PlaybookSourceKind,
    stage: &str,
    chapter_current: u32,
    chapter_total: u32,
    message: impl Into<String>,
    output_path: Option<String>,
) {
    if let Some(f) = cb {
        f(PlaybookIngestProgress {
            job_id,
            playbook: playbook.to_owned(),
            target: target.to_owned(),
            source_kind,
            stage: stage.to_owned(),
            chapter_current,
            chapter_total,
            message: message.into(),
            output_path,
        });
    }
}

/// Ingests any supported source (URL, file, folder, video, audio, PDF, DOCX, EPUB, image, or
/// `session:<uuid>`) into `<root>/<playbook>/observations/<slug>.md` and rebuilds FTS5.
#[allow(clippy::too_many_arguments)]
pub async fn ingest_source(
    root: &Path,
    raw_playbook: &str,
    target: &str,
    backend: &PlaybookBackend,
    store: Option<&Store>,
    http_client: &reqwest::Client,
    opts: &IngestOptions,
    progress_cb: Option<&ProgressCallback>,
) -> Result<PathBuf, String> {
    let job_id = Uuid::new_v4();
    let (slug, pb_dir) = ensure_playbook_dirs(root, raw_playbook)?;
    let cache_root = root.join(".cache");

    emit(
        progress_cb,
        job_id,
        &slug,
        target,
        PlaybookSourceKind::WebArticle,
        "fetching",
        0,
        0,
        format!("Fetching & normalizing `{target}`…"),
        None,
    );

    let norm_opts = SourceNormalizeOptions {
        vision_enabled: opts.vision_enabled && backend.supports_vision(),
        text_only: opts.text_only,
        max_frames_per_segment: opts.max_frames_per_chapter,
        max_frame_width: opts.max_frame_width,
    };

    let src = match normalize_source(target, store, http_client, &cache_root, &norm_opts).await {
        Ok(s) => s,
        Err(err) => {
            emit(
                progress_cb,
                job_id,
                &slug,
                target,
                PlaybookSourceKind::WebArticle,
                "error",
                0,
                0,
                err.clone(),
                None,
            );
            return Err(err);
        }
    };

    let out_slug = if src.slug_hint.is_empty() {
        format!("obs-{}", Uuid::new_v4().simple())
    } else {
        src.slug_hint.clone()
    };
    let out_path = pb_dir.join("observations").join(format!("{out_slug}.md"));
    let rel_path = format!("observations/{out_slug}.md");

    let res = if src.segments.len() > 1 {
        run_segmented_ingest(
            job_id,
            root,
            &slug,
            &out_path,
            &rel_path,
            &src,
            backend,
            &opts.lang,
            progress_cb,
        )
        .await
    } else {
        run_single_pass_ingest(
            job_id,
            root,
            &slug,
            &out_path,
            &rel_path,
            &src,
            backend,
            &opts.lang,
            progress_cb,
        )
        .await
    };

    src.cleanup_scratch();

    match res {
        Ok(()) => {
            let _ = rebuild_index_and_fts(root, &slug);
            emit(
                progress_cb,
                job_id,
                &slug,
                target,
                src.kind,
                "done",
                src.segments.len().max(1) as u32,
                src.segments.len().max(1) as u32,
                format!("Saved `{rel_path}` and updated FTS5 index."),
                Some(rel_path),
            );
            Ok(out_path)
        }
        Err(err) => {
            emit(
                progress_cb,
                job_id,
                &slug,
                target,
                src.kind,
                "error",
                0,
                src.segments.len() as u32,
                err.clone(),
                None,
            );
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_single_pass_ingest(
    job_id: Uuid,
    _root: &Path,
    slug: &str,
    out_path: &Path,
    _rel_path: &str,
    src: &crate::playbooks::sources::NormalizedSource,
    backend: &PlaybookBackend,
    lang: &str,
    progress_cb: Option<&ProgressCallback>,
) -> Result<(), String> {
    let images: Vec<PathBuf> = src
        .segments
        .first()
        .map(|s| s.image_paths.clone())
        .unwrap_or_default();

    emit(
        progress_cb,
        job_id,
        slug,
        &src.source_url,
        src.kind,
        "observing",
        1,
        1,
        format!("Observing `{}` ({})…", src.title, src.kind.as_str()),
        None,
    );

    let prompt = build_single_pass_prompt(
        slug,
        src.kind,
        &src.title,
        &src.creator,
        &src.source_url,
        &src.full_text,
        images.len(),
        lang,
    );

    let raw = backend
        .complete(system_observer(lang), &[], &prompt, &images, 16_384)
        .await?;
    let (versions, skill_level, stack, tags, body) = parse_header_metadata(&raw, slug);

    write_observation_file(
        out_path,
        &ObservationWriteSpec {
            title: &src.title,
            creator: &src.creator,
            source_url: &src.source_url,
            source_type: &src.source_type,
            source_kind: src.kind,
            transcript_source: &src.transcript_source,
            skill_level: &skill_level,
            published: &src.published,
            duration: &src.duration_label,
            chapters_observed: 1,
            versions: &versions,
            stack: &stack,
            tags: &tags,
            header_md: "",
            body_md: &body,
        },
    )
}

#[allow(clippy::too_many_arguments)]
async fn run_segmented_ingest(
    job_id: Uuid,
    _root: &Path,
    slug: &str,
    out_path: &Path,
    rel_path: &str,
    src: &crate::playbooks::sources::NormalizedSource,
    backend: &PlaybookBackend,
    lang: &str,
    progress_cb: Option<&ProgressCallback>,
) -> Result<(), String> {
    let total = src.segments.len();
    let shared_prefix = build_shared_prefix(
        slug,
        src.kind,
        &src.title,
        &src.creator,
        &src.source_url,
        &src.duration_label,
        &src.description,
        &src.full_text,
        lang,
    );

    let mut chapter_blocks: Vec<String> = Vec::with_capacity(total);
    let heading_word = if lang.eq_ignore_ascii_case("de") {
        "Kapitel"
    } else {
        "Chapter"
    };

    for seg in &src.segments {
        emit(
            progress_cb,
            job_id,
            slug,
            &src.source_url,
            src.kind,
            "observing",
            seg.index as u32,
            total as u32,
            format!(
                "Observing {heading_word} {}/{total}: {}",
                seg.index, seg.title
            ),
            Some(rel_path.to_owned()),
        );

        let turn = build_segment_observation_turn(
            slug,
            seg.index,
            total,
            &seg.title,
            &seg.range_label,
            &seg.text,
            &seg.image_labels,
            lang,
        );
        let notes = backend
            .complete(
                system_observer(lang),
                &shared_prefix,
                &turn,
                &seg.image_paths,
                16_384,
            )
            .await?;

        let block = format!(
            "### {heading_word} {}: {} (`{}`)\n\n{}\n",
            seg.index,
            seg.title,
            seg.range_label,
            notes.trim()
        );
        chapter_blocks.push(block);

        // Live incremental write after every chapter so the user can read progress immediately.
        let body_so_far = format!(
            "## Full Chapter-by-Chapter Deep Observations\n\n{}",
            chapter_blocks.join("\n---\n\n")
        );
        let _ = write_observation_file(
            out_path,
            &ObservationWriteSpec {
                title: &src.title,
                creator: &src.creator,
                source_url: &src.source_url,
                source_type: &src.source_type,
                source_kind: src.kind,
                transcript_source: &src.transcript_source,
                skill_level: "",
                published: &src.published,
                duration: &src.duration_label,
                chapters_observed: chapter_blocks.len(),
                versions: &[],
                stack: &[],
                tags: &[],
                header_md: "",
                body_md: &body_so_far,
            },
        );
    }

    // Pass 3: Executive dossier + canonical metadata
    emit(
        progress_cb,
        job_id,
        slug,
        &src.source_url,
        src.kind,
        "synthesizing",
        total as u32,
        total as u32,
        "Generating executive header & metadata…",
        Some(rel_path.to_owned()),
    );

    let all_chapters_md = chapter_blocks.join("\n---\n\n");
    let p3_prompt = build_executive_header_prompt(
        slug,
        &src.title,
        &src.creator,
        &src.source_url,
        &truncate_chars(&all_chapters_md, 140_000),
        lang,
    );
    let p3_raw = backend
        .complete(system_observer(lang), &[], &p3_prompt, &[], 8_192)
        .await?;
    let (versions, skill_level, stack, tags, header_md) = parse_header_metadata(&p3_raw, slug);

    let final_body =
        format!("---\n\n## Full Chapter-by-Chapter Deep Observations\n\n{all_chapters_md}");
    write_observation_file(
        out_path,
        &ObservationWriteSpec {
            title: &src.title,
            creator: &src.creator,
            source_url: &src.source_url,
            source_type: &src.source_type,
            source_kind: src.kind,
            transcript_source: &src.transcript_source,
            skill_level: &skill_level,
            published: &src.published,
            duration: &src.duration_label,
            chapters_observed: chapter_blocks.len(),
            versions: &versions,
            stack: &stack,
            tags: &tags,
            header_md: &header_md,
            body_md: &final_body,
        },
    )
}

/// Sequentially ingests every pending line in `queue.txt`, marking finished lines `# DONE [YYYY-MM-DD]:`.
#[allow(clippy::too_many_arguments)]
pub async fn run_queue(
    root: &Path,
    raw_playbook: &str,
    backend: &PlaybookBackend,
    store: Option<&Store>,
    http_client: &reqwest::Client,
    opts: &IngestOptions,
    synthesize_after: bool,
    progress_cb: Option<&ProgressCallback>,
) -> Result<(usize, usize), String> {
    let (slug, pb_dir) = ensure_playbook_dirs(root, raw_playbook)?;
    let pending = pending_queue_items(&pb_dir);
    let mut succeeded = 0usize;
    let mut failed = 0usize;

    for target in pending {
        match ingest_source(
            root,
            &slug,
            &target,
            backend,
            store,
            http_client,
            opts,
            progress_cb,
        )
        .await
        {
            Ok(_) => {
                let _ = mark_queue_done(&pb_dir, &target);
                succeeded += 1;
            }
            Err(_) => {
                failed += 1;
            }
        }
    }

    if synthesize_after && succeeded > 0 {
        let _ = synthesize_playbook(root, &slug, None, 2, backend, &opts.lang, progress_cb).await;
    }

    Ok((succeeded, failed))
}

/// Two-tier scalable synthesis:
/// - When `topic = Some(t)`: builds `guides/<t>.md` from chapters matching `t`.
/// - When `topic = None`: builds `PLAYBOOK.md` from Pass-3 executive dossiers + builds emergent
///   `guides/<tag>.md` for every topic tag appearing in at least `min_guide_sources` observations.
pub async fn synthesize_playbook(
    root: &Path,
    raw_playbook: &str,
    topic: Option<&str>,
    min_guide_sources: usize,
    backend: &PlaybookBackend,
    lang: &str,
    progress_cb: Option<&ProgressCallback>,
) -> Result<Vec<PathBuf>, String> {
    let job_id = Uuid::new_v4();
    let (slug, pb_dir) = ensure_playbook_dirs(root, raw_playbook)?;
    let obs = list_observations(&pb_dir);
    if obs.is_empty() {
        return Err(format!(
            "playbook `{slug}` has no observations to synthesize yet"
        ));
    }

    let mut written = Vec::new();

    if let Some(raw_topic) = topic {
        let t_slug = slugify(raw_topic, 40);
        if t_slug.is_empty() {
            return Err(format!("invalid topic `{raw_topic}`"));
        }
        let path = synthesize_single_guide(
            job_id,
            &pb_dir,
            &slug,
            raw_topic,
            &t_slug,
            &obs,
            backend,
            lang,
            progress_cb,
        )
        .await?;
        written.push(path);
        let _ = rebuild_index_and_fts(root, &slug);
        return Ok(written);
    }

    // Tier 1: Synthesize PLAYBOOK.md from concise executive dossiers
    emit(
        progress_cb,
        job_id,
        &slug,
        "PLAYBOOK.md",
        PlaybookSourceKind::TextFile,
        "synthesizing",
        1,
        1,
        format!("Synthesizing PLAYBOOK.md from {} observations…", obs.len()),
        None,
    );

    let mut dossiers = Vec::with_capacity(obs.len());
    for o in &obs {
        let fname = o
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&o.slug);
        let header = extract_executive_header(&o.body, 7_000);
        dossiers.push(format!(
            "FILE: observations/{fname}\n\
             TITLE: {}\n\
             KIND: {}\n\
             CREATOR: {}\n\
             SKILL_LEVEL: {}\n\
             STACK: {}\n\
             VERSIONS: {}\n\
             TAGS: {}\n\n\
             {header}",
            o.title,
            o.source_kind.as_str(),
            o.creator,
            if o.skill_level.is_empty() {
                "unspecified"
            } else {
                &o.skill_level
            },
            if o.stack.is_empty() {
                "—".to_owned()
            } else {
                o.stack.join(", ")
            },
            if o.versions.is_empty() {
                "—".to_owned()
            } else {
                o.versions.join(", ")
            },
            o.tags.join(", ")
        ));
    }

    let bundle = truncate_chars(&dossiers.join("\n\n====================\n\n"), 220_000);
    let pb_prompt = build_synthesize_playbook_prompt(&slug, &bundle, obs.len(), lang);
    let pb_md = backend
        .complete(system_observer(lang), &[], &pb_prompt, &[], 24_576)
        .await?;
    let pb_path = pb_dir.join("PLAYBOOK.md");
    fs::write(&pb_path, format!("{}\n", pb_md.trim()))
        .map_err(|e| format!("failed writing PLAYBOOK.md: {e}"))?;
    written.push(pb_path);

    // Tier 2: Emergent topic guides for recurring tags (>= min_guide_sources)
    let threshold = min_guide_sources.max(2);
    let mut tag_counts: HashMap<String, usize> = HashMap::new();
    for o in &obs {
        let uniq: HashSet<&String> = o.tags.iter().collect();
        for t in uniq {
            *tag_counts.entry(t.clone()).or_insert(0) += 1;
        }
    }
    let mut emergent: Vec<(String, usize)> = tag_counts
        .into_iter()
        .filter(|(_, c)| *c >= threshold)
        .collect();
    emergent.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for (tag, _) in emergent.into_iter().take(12) {
        if let Ok(path) = synthesize_single_guide(
            job_id,
            &pb_dir,
            &slug,
            &tag,
            &tag,
            &obs,
            backend,
            lang,
            progress_cb,
        )
        .await
        {
            written.push(path);
        }
    }

    let _ = rebuild_index_and_fts(root, &slug);
    emit(
        progress_cb,
        job_id,
        &slug,
        "PLAYBOOK.md",
        PlaybookSourceKind::TextFile,
        "done",
        written.len() as u32,
        written.len() as u32,
        format!(
            "Synthesized PLAYBOOK.md + {} emergent guide(s).",
            written.len().saturating_sub(1)
        ),
        Some("PLAYBOOK.md".to_owned()),
    );
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
async fn synthesize_single_guide(
    job_id: Uuid,
    pb_dir: &Path,
    slug: &str,
    topic: &str,
    t_slug: &str,
    obs: &[ObservationDoc],
    backend: &PlaybookBackend,
    lang: &str,
    progress_cb: Option<&ProgressCallback>,
) -> Result<PathBuf, String> {
    let mut parts = Vec::new();
    let mut matched_sources = 0usize;

    for o in obs {
        let ch_blocks = matching_chapters_for_topic(o, topic, t_slug);
        if ch_blocks.is_empty() {
            continue;
        }
        matched_sources += 1;
        let fname = o
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&o.slug);
        parts.push(format!(
            "FILE: observations/{fname}\nTITLE: {}\nCREATOR: {}\nSTACK: {}\nTAGS: {}\n\n{}",
            o.title,
            o.creator,
            o.stack.join(", "),
            o.tags.join(", "),
            ch_blocks.join("\n\n")
        ));
    }

    if parts.is_empty() {
        return Err(format!("no chapters matching topic `{topic}` in `{slug}`"));
    }

    emit(
        progress_cb,
        job_id,
        slug,
        &format!("guides/{t_slug}.md"),
        PlaybookSourceKind::TextFile,
        "synthesizing",
        1,
        1,
        format!("Synthesizing guide `guides/{t_slug}.md` ({matched_sources} sources)…"),
        None,
    );

    let bundle = truncate_chars(&parts.join("\n\n====================\n\n"), 220_000);
    let prompt = build_synthesize_guide_prompt(slug, t_slug, &bundle, matched_sources, lang);
    let guide_md = backend
        .complete(system_observer(lang), &[], &prompt, &[], 20_480)
        .await?;
    let out_path = pb_dir.join("guides").join(format!("{t_slug}.md"));
    fs::write(&out_path, format!("{}\n", guide_md.trim()))
        .map_err(|e| format!("failed writing guide {t_slug}: {e}"))?;
    Ok(out_path)
}

fn matching_chapters_for_topic(o: &ObservationDoc, topic: &str, t_slug: &str) -> Vec<String> {
    let mut needles = Vec::new();
    for raw in [topic, t_slug, &t_slug.replace('-', " ")] {
        let clean = raw.trim().to_ascii_lowercase();
        if clean.len() >= 2 && !needles.contains(&clean) {
            needles.push(clean);
        }
    }
    let chapters = split_observation_chapters(&o.body);
    let mut matched = Vec::new();
    for ch in chapters {
        let hay = format!("{}\n{}", ch.title, ch.body).to_ascii_lowercase();
        if needles.iter().any(|n| hay.contains(n)) {
            matched.push(ch.body);
        }
    }
    if !matched.is_empty() {
        return matched;
    }
    if o.tags.iter().any(|t| t == t_slug)
        || needles
            .iter()
            .any(|n| o.title.to_ascii_lowercase().contains(n))
    {
        return vec![extract_executive_header(&o.body, 7_000)];
    }
    Vec::new()
}

/// Grounded Q&A (`consult`) retrieving top BM25 chapters and answering strictly from Playbook excerpts.
pub async fn consult_playbook(
    root: &Path,
    raw_playbook: &str,
    question: &str,
    limit: usize,
    backend: &PlaybookBackend,
    lang: &str,
) -> Result<(String, Vec<PlaybookSearchHit>), String> {
    let slug = sanitize_playbook_slug(raw_playbook)?;
    let hits = search_chapters(root, &slug, question, limit.clamp(1, 12))?;
    if hits.is_empty() {
        return Ok((
            format!(
                "No matching chapters found in playbook `{slug}` for \"{question}\". Ingest relevant sources first."
            ),
            Vec::new(),
        ));
    }

    let mut chunks = Vec::with_capacity(hits.len());
    for h in &hits {
        let body = h.body.as_deref().unwrap_or(&h.snippet);
        chunks.push(format!(
            "=== SOURCE: {} ({}) [{}] ===\nStack: {} | Skill: {} | Tags: {}\n\n{}",
            h.rel_path,
            h.title,
            h.time_range,
            h.stack,
            h.skill_level,
            h.tags,
            truncate_chars(body, 14_000)
        ));
    }

    let prompt = build_consult_prompt(&slug, question, &chunks.join("\n\n---\n\n"), lang);
    let answer = backend
        .complete(system_observer(lang), &[], &prompt, &[], 8_192)
        .await?;
    Ok((answer, hits))
}

/// Directly contributes a structured observation from a coding session or agent (`playbook_contribute`).
#[allow(clippy::too_many_arguments)]
pub fn contribute_observation(
    root: &Path,
    raw_playbook: &str,
    title: &str,
    creator: &str,
    body: &str,
    tags: &[String],
    stack: &[String],
    skill_level: Option<&str>,
) -> Result<String, String> {
    let clean_title = title.trim();
    if clean_title.is_empty() {
        return Err("observation title cannot be empty".to_owned());
    }
    let clean_body = body.trim();
    if clean_body.is_empty() {
        return Err("observation body cannot be empty".to_owned());
    }
    let (slug, pb_dir) = ensure_playbook_dirs(root, raw_playbook)?;
    let obs_slug = format!(
        "note-{}-{}",
        slugify(clean_title, 40),
        &Uuid::new_v4().simple().to_string()[..6]
    );
    let rel_path = format!("observations/{obs_slug}.md");
    let out_path = pb_dir.join(&rel_path);
    let normalized_tags = clean_tags(tags, &slug, 8);
    let skill = skill_level
        .map(str::trim)
        .filter(|s| matches!(*s, "beginner" | "intermediate" | "advanced"))
        .unwrap_or("intermediate");

    write_observation_file(
        &out_path,
        &ObservationWriteSpec {
            title: clean_title,
            creator,
            source_url: "hespa://contribution",
            source_type: "contribution",
            source_kind: PlaybookSourceKind::Session,
            transcript_source: "hespa-session",
            skill_level: skill,
            published: "",
            duration: "",
            chapters_observed: 1,
            versions: &[],
            stack,
            tags: &normalized_tags,
            header_md: "",
            body_md: clean_body,
        },
    )?;

    let _ = rebuild_index_and_fts(root, &slug);
    Ok(rel_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};
    use hespa_proto::PlaybookLlmConfig;
    use serde_json::json;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn mock_openai_endpoint_runs_ingest_synthesize_and_consult_end_to_end() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|Json(payload): Json<serde_json::Value>| async move {
                let text = payload.to_string();
                let content = if text.contains("living master handbook") {
                    "# Playbook: systems\n\n## Core Principles\n- Use bounded queues (see observations/sample.md)."
                } else if text.contains("Answer this practical question") {
                    "### Direct Answer & Recommended Workflow\nAlways use bounded channels [sample-notes]."
                } else {
                    "Versions: Tokio 1.40\nSkill-Level: intermediate\nStack: Rust, Tokio\nTags: backpressure, bounded-channels\n\n## Core Essence & Gold Nuggets\nUse bounded `mpsc::channel(256)` to enforce backpressure."
                };
                Json(json!({
                    "choices": [{ "message": { "content": content } }]
                }))
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let pb_root = tmp.path().join("playbooks");
        let sample_file = tmp.path().join("sample-notes.md");
        fs::write(
            &sample_file,
            "# Sample Notes\nUse bounded mpsc channels in Tokio for backpressure.\n",
        )
        .unwrap();

        let backend = PlaybookBackend::OpenAiCompatible {
            config: PlaybookLlmConfig {
                base_url: format!("http://{addr}/v1"),
                model: "mock-model".to_owned(),
                api_key_env: None,
                supports_vision: false,
                max_frames_per_chapter: 4,
                max_frame_width: 1024,
            },
            http_client: reqwest::Client::builder().no_proxy().build().unwrap(),
        };

        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ev_clone = Arc::clone(&events);
        let cb: ProgressCallback = Arc::new(move |p| {
            ev_clone.lock().unwrap().push(p.stage);
        });

        let out = ingest_source(
            &pb_root,
            "systems",
            &sample_file.to_string_lossy(),
            &backend,
            None,
            &reqwest::Client::new(),
            &IngestOptions::default(),
            Some(&cb),
        )
        .await
        .unwrap();
        assert!(out.is_file());
        let recorded = events.lock().unwrap().clone();
        assert!(recorded.contains(&"fetching".to_owned()));
        assert!(recorded.contains(&"done".to_owned()));

        let synth = synthesize_playbook(&pb_root, "systems", None, 2, &backend, "en", None)
            .await
            .unwrap();
        assert!(!synth.is_empty());
        let pb_md = fs::read_to_string(pb_root.join("systems/PLAYBOOK.md")).unwrap();
        assert!(pb_md.contains("Use bounded queues"));

        let (answer, cites) = consult_playbook(
            &pb_root,
            "systems",
            "bounded channels backpressure",
            5,
            &backend,
            "en",
        )
        .await
        .unwrap();
        assert!(answer.contains("bounded channels"));
        assert!(!cites.is_empty());

        server.abort();
    }
}
