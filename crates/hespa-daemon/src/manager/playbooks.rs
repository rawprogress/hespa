use std::path::PathBuf;
use std::sync::Arc;

use uuid::Uuid;

use crate::manager::{DaemonBroadcast, SessionManager};

impl SessionManager {
    /// Configures `[playbooks]` settings from `config.toml` at daemon startup.
    pub async fn set_playbooks_config(&self, cfg: hespa_proto::PlaybookConfig) {
        *self.playbooks_config.write().await = cfg;
    }

    /// Resolves the active Playbooks root directory (`HESPA_PLAYBOOKS_DIR` -> `config.playbooks.dir` -> `<data_dir>/playbooks`).
    pub async fn playbooks_root(&self) -> PathBuf {
        let cfg = self.playbooks_config.read().await.clone();
        crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg)
    }

    /// Lists all Playbooks along with auto-detected media & LLM capabilities.
    pub async fn list_playbooks(
        &self,
    ) -> Result<
        (
            Vec<hespa_proto::PlaybookSummary>,
            hespa_proto::PlaybookCapabilities,
        ),
        String,
    > {
        let cfg = self.playbooks_config.read().await.clone();
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let caps = crate::playbooks::detect_capabilities(&root, &cfg);
        let list = crate::playbooks::list_playbooks(&root)?;
        Ok((list, caps))
    }

    /// Creates a new Playbook directory with starter `PLAYBOOK.md`, `queue.txt`, and FTS5 index.
    #[allow(clippy::type_complexity)]
    pub async fn init_playbook(
        &self,
        name: &str,
    ) -> Result<
        (
            hespa_proto::PlaybookSummary,
            String,
            Vec<hespa_proto::PlaybookGuideSummary>,
            Vec<hespa_proto::PlaybookObservationSummary>,
            Vec<String>,
        ),
        String,
    > {
        let root = self.playbooks_root().await;
        let (slug, _) = crate::playbooks::ensure_playbook_dirs(&root, name)?;
        let _ = crate::playbooks::rebuild_index_and_fts(&root, &slug);
        crate::playbooks::get_playbook_detail(&root, &slug)
    }

    /// Returns full structured detail for a single Playbook.
    #[allow(clippy::type_complexity)]
    pub async fn get_playbook(
        &self,
        name: &str,
    ) -> Result<
        (
            hespa_proto::PlaybookSummary,
            String,
            Vec<hespa_proto::PlaybookGuideSummary>,
            Vec<hespa_proto::PlaybookObservationSummary>,
            Vec<String>,
        ),
        String,
    > {
        let root = self.playbooks_root().await;
        crate::playbooks::get_playbook_detail(&root, name)
    }

    /// Safely reads a document inside a Playbook.
    pub async fn read_playbook_doc(
        &self,
        playbook: &str,
        rel_path: &str,
    ) -> Result<String, String> {
        let root = self.playbooks_root().await;
        crate::playbooks::read_playbook_doc(&root, playbook, rel_path)
    }

    /// Runs chapter-level FTS5 BM25 search inside a Playbook.
    pub async fn search_playbook(
        &self,
        playbook: &str,
        query: &str,
        limit: u32,
        context: bool,
    ) -> Result<Vec<hespa_proto::PlaybookSearchHit>, String> {
        let root = self.playbooks_root().await;
        crate::playbooks::search_playbook(&root, playbook, query, limit as usize, context)
    }

    /// Appends unique targets to a Playbook's `queue.txt` and returns updated Playbook detail.
    #[allow(clippy::type_complexity)]
    pub async fn add_playbook_queue(
        &self,
        playbook: &str,
        targets: &[String],
    ) -> Result<
        (
            hespa_proto::PlaybookSummary,
            String,
            Vec<hespa_proto::PlaybookGuideSummary>,
            Vec<hespa_proto::PlaybookObservationSummary>,
            Vec<String>,
        ),
        String,
    > {
        let root = self.playbooks_root().await;
        let _ = crate::playbooks::add_queue_items(&root, playbook, targets)?;
        crate::playbooks::get_playbook_detail(&root, playbook)
    }

    /// Contributes a structured craft observation directly (self-learning from coding sessions / MCP).
    #[allow(clippy::too_many_arguments)]
    pub async fn contribute_playbook(
        &self,
        playbook: &str,
        title: &str,
        creator: &str,
        body: &str,
        tags: &[String],
        stack: &[String],
        skill_level: Option<&str>,
    ) -> Result<String, String> {
        let root = self.playbooks_root().await;
        crate::playbooks::contribute_observation(
            &root,
            playbook,
            title,
            creator,
            body,
            tags,
            stack,
            skill_level,
        )
    }

    pub(super) async fn resolve_playbook_backend(
        &self,
        bot_id: Option<Uuid>,
    ) -> Result<
        (
            crate::playbooks::llm::PlaybookBackend,
            hespa_proto::PlaybookConfig,
        ),
        String,
    > {
        let cfg = self.playbooks_config.read().await.clone();

        if let Some(bid) = bot_id {
            let bot = self.store.get_bot(bid).map_err(|e| e.to_string())?;
            return Ok((
                crate::playbooks::llm::PlaybookBackend::HespaBot {
                    bot,
                    engine_factory: Arc::clone(&self.engine_factory),
                },
                cfg,
            ));
        }

        if let Some(ref llm_cfg) = cfg.llm
            && !llm_cfg.base_url.trim().is_empty()
            && !llm_cfg.model.trim().is_empty()
        {
            return Ok((
                crate::playbooks::llm::PlaybookBackend::OpenAiCompatible {
                    config: llm_cfg.clone(),
                    http_client: self.http_client.clone(),
                },
                cfg,
            ));
        }

        let bots = self.store.list_bots().map_err(|e| e.to_string())?;
        let chosen = cfg
            .default_bot
            .as_deref()
            .and_then(|name| {
                bots.iter()
                    .find(|b| b.name.eq_ignore_ascii_case(name.trim()))
                    .cloned()
            })
            .or_else(|| bots.into_iter().next())
            .ok_or_else(|| {
                "no playbook LLM configured (`[playbooks.llm]`) and no Hespa bots available — create a bot or configure `[playbooks.llm]` in config.toml"
                    .to_owned()
            })?;

        Ok((
            crate::playbooks::llm::PlaybookBackend::HespaBot {
                bot: chosen,
                engine_factory: Arc::clone(&self.engine_factory),
            },
            cfg,
        ))
    }

    pub(super) fn playbook_progress_cb(&self) -> crate::playbooks::ProgressCallback {
        let tx = self.tx.clone();
        Arc::new(move |progress| {
            let _ = tx.send(DaemonBroadcast::PlaybookIngestProgress(progress));
        })
    }

    /// Ingests any supported source into a Playbook, streaming progress over `DaemonBroadcast`.
    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_playbook_source(
        &self,
        playbook: &str,
        target: &str,
        bot_id: Option<Uuid>,
        lang: Option<String>,
        vision: Option<bool>,
        text_only: bool,
        max_frames: Option<u32>,
    ) -> Result<String, String> {
        let (backend, cfg) = self.resolve_playbook_backend(bot_id).await?;
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let opts = crate::playbooks::IngestOptions {
            lang: lang
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| cfg.default_lang.clone()),
            vision_enabled: vision.unwrap_or_else(|| backend.supports_vision()),
            text_only,
            max_frames_per_chapter: max_frames
                .or_else(|| cfg.llm.as_ref().map(|l| l.max_frames_per_chapter))
                .unwrap_or(hespa_proto::DEFAULT_PLAYBOOK_MAX_FRAMES),
            max_frame_width: cfg
                .llm
                .as_ref()
                .map_or(hespa_proto::DEFAULT_PLAYBOOK_FRAME_WIDTH, |l| {
                    l.max_frame_width
                }),
        };
        let cb = self.playbook_progress_cb();
        let path = crate::playbooks::ingest_source(
            &root,
            playbook,
            target,
            &backend,
            Some(&self.store),
            &self.http_client,
            &opts,
            Some(&cb),
        )
        .await?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// Processes all pending entries in `<playbook>/queue.txt`.
    pub async fn run_playbook_queue(
        &self,
        playbook: &str,
        bot_id: Option<Uuid>,
        lang: Option<String>,
        synthesize_after: bool,
    ) -> Result<(usize, usize), String> {
        let (backend, cfg) = self.resolve_playbook_backend(bot_id).await?;
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let opts = crate::playbooks::IngestOptions {
            lang: lang
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| cfg.default_lang.clone()),
            vision_enabled: backend.supports_vision(),
            text_only: false,
            max_frames_per_chapter: cfg
                .llm
                .as_ref()
                .map_or(hespa_proto::DEFAULT_PLAYBOOK_MAX_FRAMES, |l| {
                    l.max_frames_per_chapter
                }),
            max_frame_width: cfg
                .llm
                .as_ref()
                .map_or(hespa_proto::DEFAULT_PLAYBOOK_FRAME_WIDTH, |l| {
                    l.max_frame_width
                }),
        };
        let cb = self.playbook_progress_cb();
        crate::playbooks::run_queue(
            &root,
            playbook,
            &backend,
            Some(&self.store),
            &self.http_client,
            &opts,
            synthesize_after,
            Some(&cb),
        )
        .await
    }

    /// Synthesizes `PLAYBOOK.md` and emergent topic guides (or a single `--topic` guide).
    pub async fn synthesize_playbook(
        &self,
        playbook: &str,
        topic: Option<&str>,
        bot_id: Option<Uuid>,
        lang: Option<String>,
        min_guide_sources: Option<u32>,
    ) -> Result<Vec<PathBuf>, String> {
        let (backend, cfg) = self.resolve_playbook_backend(bot_id).await?;
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let eff_lang = lang
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| cfg.default_lang.clone());
        let cb = self.playbook_progress_cb();
        crate::playbooks::synthesize_playbook(
            &root,
            playbook,
            topic,
            min_guide_sources.unwrap_or(2) as usize,
            &backend,
            &eff_lang,
            Some(&cb),
        )
        .await
    }

    /// Grounded Q&A strictly citing retrieved Playbook chapters.
    pub async fn consult_playbook(
        &self,
        playbook: &str,
        question: &str,
        bot_id: Option<Uuid>,
        lang: Option<String>,
        limit: Option<u32>,
    ) -> Result<(String, Vec<hespa_proto::PlaybookSearchHit>), String> {
        let (backend, cfg) = self.resolve_playbook_backend(bot_id).await?;
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let eff_lang = lang
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| cfg.default_lang.clone());
        crate::playbooks::consult_playbook(
            &root,
            playbook,
            question,
            limit.unwrap_or(6) as usize,
            &backend,
            &eff_lang,
        )
        .await
    }

    // =========================================================================
    // v0.4.0 Upgrades: Sandbox, Host Auth, Pairing, Portable Skills, Scratchpad, CI Contracts
    // =========================================================================
}
