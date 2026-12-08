//! Native, 100% open-source, multi-media AI Playbooks subsystem for Hespa.
//!
//! Stores portable Markdown + YAML frontmatter under `<data_dir>/playbooks/<slug>/`
//! (or `HESPA_PLAYBOOKS_DIR` / `config.playbooks.dir`) with chapter-level SQLite FTS5
//! BM25 retrieval, universal media/content adapters, dual LLM/bot execution, and MCP integration.

pub mod llm;
pub mod pipeline;
pub mod prompts;
pub mod sources;
pub mod store;

pub use pipeline::{
    IngestOptions, ProgressCallback, consult_playbook, contribute_observation, ingest_source,
    run_queue, synthesize_playbook,
};
pub use store::{
    add_queue_items, detect_capabilities, ensure_playbook_dirs, get_playbook_detail,
    list_playbooks, read_playbook_doc, rebuild_index_and_fts, resolve_playbooks_root,
    sanitize_playbook_slug, search_chapters, search_playbook,
};
