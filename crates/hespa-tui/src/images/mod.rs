//! Inline chat images: which images a thread shows, how the terminal draws them, and the
//! caches behind the thumbnails and the full-screen viewer.
//!
//! Images come from user attachments (composer, pasted screenshots, channel photos), tool
//! results (`tool_image`) and image deliverables. The TUI never opens the daemon's files
//! through SQLite: it reads the path directly when the daemon runs on this machine and
//! otherwise fetches `GET /deliverables/{id}` or `GET /attachments/{session}/{seq}/{index}`.
//!
//! Decoding, downscaling and protocol encoding (Kitty, iTerm2, Sixel, half blocks) run on
//! tokio's blocking pool; the render pass only reads finished encodings and queues what it
//! is missing, so drawing never waits on an image. Decoded images are cached by content
//! hash under a memory budget, encodings per (image, cell size).

mod loader;
mod paint;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use hespa_proto::{Attachment, DeliverableFile, DeliverableKind, EventPayload, TuiImageProtocol};
use image::DynamicImage;
use ratatui::layout::Size;
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::sliced::SlicedProtocol;
use uuid::Uuid;

use crate::fx::ColorCaps;

pub use loader::{FetchConfig, decode_image, demo_asset, http_base_from_ws_url};
pub(crate) use paint::{draw_image_viewer, paint_chat_images};

/// Rows a chat thumbnail reserves (the image keeps its aspect ratio inside).
pub const THUMB_ROWS: u16 = 7;
/// Widest a chat thumbnail gets, in cells.
pub const THUMB_MAX_COLS: u16 = 48;
/// Decoded images keep at most this many pixels on their longer edge.
pub const MASTER_MAX_EDGE: u32 = 2048;
/// Memory budget for decoded images (RGBA bytes); least recently used ones are dropped.
pub const MASTER_BUDGET_BYTES: usize = 96 * 1024 * 1024;
/// Protocol encodings kept (thumbnails and viewer sizes); least recently used are dropped.
pub const MAX_ENCODINGS: usize = 48;
/// Longest wait for the terminal's answer to the graphics capability query, in ms.
pub const QUERY_TIMEOUT_MS: i32 = 600;
/// Image loads and encodes running at once.
const MAX_CONCURRENT_JOBS: usize = 3;

/// Where an image's bytes come from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageSource {
    /// A stored deliverable (tool screenshot, image deliverable): `GET /deliverables/{id}`.
    Deliverable { id: String, path: String },
    /// An image attached to the user message at `seq`:
    /// `GET /attachments/{session_id}/{seq}/{index}`.
    Attachment {
        session_id: Uuid,
        seq: i64,
        index: usize,
        path: String,
    },
}

impl ImageSource {
    /// The file's path on the daemon's machine.
    pub fn path(&self) -> &str {
        match self {
            Self::Deliverable { path, .. } | Self::Attachment { path, .. } => path,
        }
    }
}

/// One image shown in a chat thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    /// Stable identity (cache key, click target).
    pub key: String,
    pub source: ImageSource,
    pub filename: String,
    pub media_type: String,
    /// `0` when unknown.
    pub size_bytes: u64,
    /// Pixel size as reported by the event (tool images); learned on decode otherwise.
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl ImageRef {
    /// A stored deliverable or tool-result image.
    pub fn from_deliverable(
        file: &DeliverableFile,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Self {
        Self {
            key: format!("d:{}", file.id),
            source: ImageSource::Deliverable {
                id: file.id.clone(),
                path: file.path.clone(),
            },
            filename: file.filename.clone(),
            media_type: file.mime_type.clone(),
            size_bytes: file.size_bytes,
            width,
            height,
        }
    }

    /// The `index`-th attachment of the user message at `seq`, when it is an image.
    pub fn from_attachment(
        session_id: Uuid,
        seq: i64,
        index: usize,
        attachment: &Attachment,
    ) -> Option<Self> {
        let Attachment::Image { path, media_type } = attachment else {
            return None;
        };
        let size_bytes = std::fs::metadata(path).map_or(0, |m| m.len());
        Some(Self {
            key: format!("a:{session_id}:{seq}:{index}"),
            source: ImageSource::Attachment {
                session_id,
                seq,
                index,
                path: path.clone(),
            },
            filename: attachment.filename().to_owned(),
            media_type: media_type.clone(),
            size_bytes,
            width: None,
            height: None,
        })
    }

    /// Image deliverables of a `deliverables` event.
    pub fn from_deliverables(files: &[DeliverableFile]) -> impl Iterator<Item = Self> + '_ {
        files
            .iter()
            .filter(|f| f.kind == DeliverableKind::Image)
            .map(|f| Self::from_deliverable(f, None, None))
    }
}

/// `🖼 name · 1280×720 · 240 KB` (dimensions and size only when known).
pub fn image_caption(image: &ImageRef, dims: Option<(u32, u32)>) -> String {
    let mut caption = format!("🖼 {}", image.filename);
    let dims = match (image.width, image.height) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => dims,
    };
    if let Some((w, h)) = dims {
        caption.push_str(&format!(" · {w}×{h}"));
    }
    if image.size_bytes > 0 {
        caption.push_str(&format!(
            " · {}",
            crate::app::format_file_size(image.size_bytes)
        ));
    }
    caption
}

/// Every image of a thread in transcript order: user attachments, tool images (also those
/// of subagents) and image deliverables.
pub fn thread_images(session_id: Uuid, events: &[hespa_proto::SessionEvent]) -> Vec<ImageRef> {
    let mut out: Vec<ImageRef> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |image: ImageRef, out: &mut Vec<ImageRef>| {
        if seen.insert(image.key.clone()) {
            out.push(image);
        }
    };
    for ev in events {
        let payload = match &ev.payload {
            EventPayload::SubagentActivity { event, .. } => event.as_ref(),
            other => other,
        };
        match payload {
            EventPayload::UserMessage { attachments, .. } => {
                for (index, att) in attachments.iter().enumerate() {
                    if let Some(image) = ImageRef::from_attachment(session_id, ev.seq, index, att) {
                        push(image, &mut out);
                    }
                }
            }
            EventPayload::ToolImage {
                file: Some(file),
                width,
                height,
                ..
            } => push(ImageRef::from_deliverable(file, *width, *height), &mut out),
            EventPayload::Deliverables { files } => {
                for image in ImageRef::from_deliverables(files) {
                    push(image, &mut out);
                }
            }
            _ => {}
        }
    }
    out
}

/// The full-screen viewer (`Modal::ImageViewer`): the thread's images and the one shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageViewerState {
    pub images: Vec<ImageRef>,
    pub index: usize,
}

impl ImageViewerState {
    /// Viewer over `images` starting at the image with `key` (else the newest).
    pub fn open(images: Vec<ImageRef>, key: Option<&str>) -> Option<Self> {
        if images.is_empty() {
            return None;
        }
        let index = key
            .and_then(|k| images.iter().position(|i| i.key == k))
            .unwrap_or(images.len() - 1);
        Some(Self { images, index })
    }

    /// The image shown.
    pub fn current(&self) -> Option<&ImageRef> {
        self.images.get(self.index)
    }

    /// Steps to the next (`forward`) or previous image, wrapping around.
    pub fn step(&mut self, forward: bool) {
        let n = self.images.len();
        if n == 0 {
            return;
        }
        self.index = if forward {
            (self.index + 1) % n
        } else {
            (self.index + n - 1) % n
        };
    }
}

/// Graphics protocols that draw real pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsKind {
    Kitty,
    Iterm2,
    Sixel,
}

impl GraphicsKind {
    const fn protocol_type(self) -> ProtocolType {
        match self {
            Self::Kitty => ProtocolType::Kitty,
            Self::Iterm2 => ProtocolType::Iterm2,
            Self::Sixel => ProtocolType::Sixel,
        }
    }
}

/// How images are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderMode {
    /// A terminal graphics protocol.
    Graphics(GraphicsKind),
    /// Unicode half blocks with 24-bit colors.
    Halfblocks,
    /// No pixels: one metadata line per image.
    Placeholder,
}

impl RenderMode {
    /// Short label for the viewer and diagnostics.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Graphics(GraphicsKind::Kitty) => "kitty",
            Self::Graphics(GraphicsKind::Iterm2) => "iterm2",
            Self::Graphics(GraphicsKind::Sixel) => "sixel",
            Self::Halfblocks => "halfblocks",
            Self::Placeholder => "off",
        }
    }

    /// `true` when images are drawn with pixels or half blocks.
    pub const fn draws_pixels(self) -> bool {
        !matches!(self, Self::Placeholder)
    }
}

/// Picks the render mode from the `[tui] image_protocol` setting, the protocol the terminal
/// answered with (`None` when it was not asked or did not answer) and its color depth.
///
/// `auto` takes a detected graphics protocol, else half blocks on true-color terminals and
/// metadata lines elsewhere (half blocks look broken with 256 colors). A forced protocol is
/// used as asked.
pub fn select_render_mode(
    setting: TuiImageProtocol,
    detected: Option<ProtocolType>,
    caps: ColorCaps,
) -> RenderMode {
    match setting {
        TuiImageProtocol::Off => RenderMode::Placeholder,
        TuiImageProtocol::Kitty => RenderMode::Graphics(GraphicsKind::Kitty),
        TuiImageProtocol::Iterm2 => RenderMode::Graphics(GraphicsKind::Iterm2),
        TuiImageProtocol::Sixel => RenderMode::Graphics(GraphicsKind::Sixel),
        TuiImageProtocol::Halfblocks => RenderMode::Halfblocks,
        TuiImageProtocol::Auto => match detected {
            Some(ProtocolType::Kitty) => RenderMode::Graphics(GraphicsKind::Kitty),
            Some(ProtocolType::Iterm2) => RenderMode::Graphics(GraphicsKind::Iterm2),
            Some(ProtocolType::Sixel) => RenderMode::Graphics(GraphicsKind::Sixel),
            Some(ProtocolType::Halfblocks) | None if caps == ColorCaps::TrueColor => {
                RenderMode::Halfblocks
            }
            Some(ProtocolType::Halfblocks) | None => RenderMode::Placeholder,
        },
    }
}

/// Builds the picker for `setting`: asks the terminal (font size and graphics support)
/// unless images are off or half blocks are forced. Must run before the event stream reads
/// stdin. The query waits at most [`QUERY_TIMEOUT_MS`]: a terminal that does not answer
/// (tmux without `allow-passthrough`) falls back to half blocks without a long startup stall.
/// Returns the picker (with the chosen protocol set) and the render mode.
pub fn detect_picker(setting: TuiImageProtocol, caps: ColorCaps) -> (Option<Picker>, RenderMode) {
    let queried = match setting {
        TuiImageProtocol::Off => return (None, RenderMode::Placeholder),
        TuiImageProtocol::Halfblocks => None,
        _ => Picker::from_query_stdio_with_options(QueryStdioOptions {
            timeout_ms: QUERY_TIMEOUT_MS,
            ..QueryStdioOptions::default()
        })
        .ok(),
    };
    let detected = queried.as_ref().map(Picker::protocol_type);
    let mode = select_render_mode(setting, detected, caps);
    let mut picker = queried.unwrap_or_else(Picker::halfblocks);
    match mode {
        RenderMode::Graphics(kind) => picker.set_protocol_type(kind.protocol_type()),
        RenderMode::Halfblocks => picker.set_protocol_type(ProtocolType::Halfblocks),
        RenderMode::Placeholder => return (None, mode),
    }
    (Some(picker), mode)
}

/// Load state of one [`ImageRef`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState {
    Loading,
    /// Decoded; `hash` keys the decoded image and its encodings, `width`×`height` is the
    /// original pixel size.
    Ready {
        hash: u64,
        width: u32,
        height: u32,
    },
    Failed(String),
}

/// A protocol encoding of one decoded image at one cell size.
enum Encoding {
    Pending,
    Ready(Arc<SlicedProtocol>),
    Failed,
}

/// What the painter can draw for an image right now.
pub(crate) enum Drawable {
    Ready(Arc<SlicedProtocol>),
    Loading,
    Failed(String),
}

/// (content hash, columns, rows, upscale).
type EncodingKey = (u64, u16, u16, bool);

/// Work for the background pool.
enum Job {
    Load {
        key: String,
        source: ImageSource,
    },
    Encode {
        hash: u64,
        image: Arc<DynamicImage>,
        size: Size,
        upscale: bool,
    },
}

/// Finished background work.
enum JobResult {
    Loaded {
        key: String,
        hash: u64,
        image: Arc<DynamicImage>,
        width: u32,
        height: u32,
    },
    LoadFailed {
        key: String,
        error: String,
    },
    Encoded {
        key: EncodingKey,
        protocol: Box<SlicedProtocol>,
    },
    EncodeFailed {
        key: EncodingKey,
    },
}

/// Decoded images by content hash, least recently used first, under a byte budget.
#[derive(Default)]
struct MasterCache {
    images: HashMap<u64, Arc<DynamicImage>>,
    order: VecDeque<u64>,
    bytes: usize,
}

impl MasterCache {
    fn image_bytes(image: &DynamicImage) -> usize {
        (image.width() as usize) * (image.height() as usize) * 4
    }

    fn get(&mut self, hash: u64) -> Option<Arc<DynamicImage>> {
        let image = self.images.get(&hash).cloned()?;
        self.touch(hash);
        Some(image)
    }

    fn touch(&mut self, hash: u64) {
        if let Some(pos) = self.order.iter().position(|h| *h == hash) {
            self.order.remove(pos);
        }
        self.order.push_back(hash);
    }

    fn insert(&mut self, hash: u64, image: Arc<DynamicImage>, budget: usize) {
        if let Some(old) = self.images.insert(hash, Arc::clone(&image)) {
            self.bytes = self.bytes.saturating_sub(Self::image_bytes(&old));
        }
        self.bytes = self.bytes.saturating_add(Self::image_bytes(&image));
        self.touch(hash);
        // Keep at least the newest image even when it alone exceeds the budget.
        while self.bytes > budget && self.order.len() > 1 {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(dropped) = self.images.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(Self::image_bytes(&dropped));
            }
        }
    }
}

/// Protocol encodings, least recently used first.
#[derive(Default)]
struct EncodingCache {
    slots: HashMap<EncodingKey, Encoding>,
    order: VecDeque<EncodingKey>,
}

impl EncodingCache {
    fn touch(&mut self, key: EncodingKey) {
        if let Some(pos) = self.order.iter().position(|k| *k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key);
    }

    fn insert(&mut self, key: EncodingKey, encoding: Encoding, cap: usize) {
        self.slots.insert(key, encoding);
        self.touch(key);
        while self.order.len() > cap {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.slots.remove(&oldest);
        }
    }
}

/// Background pool: a job queue drained by spawned tokio tasks and a result channel the UI
/// polls once per frame.
struct Worker {
    fetch: Arc<FetchConfig>,
    picker: Picker,
    results_tx: tokio::sync::mpsc::UnboundedSender<JobResult>,
    results_rx: tokio::sync::mpsc::UnboundedReceiver<JobResult>,
    permits: Arc<tokio::sync::Semaphore>,
}

/// Inline image state owned by `AppState`.
pub struct InlineImages {
    /// `[tui] inline_images`: thumbnails in the chat (else metadata lines).
    pub inline: bool,
    /// How pixels are drawn; [`RenderMode::Placeholder`] until [`Self::init`].
    pub mode: RenderMode,
    picker: Option<Picker>,
    worker: Option<Worker>,
    states: RefCell<HashMap<String, LoadState>>,
    /// Images the chat showed, by key (the painter looks thumbnails up here).
    refs: RefCell<HashMap<String, ImageRef>>,
    masters: RefCell<MasterCache>,
    encodings: RefCell<EncodingCache>,
    /// Loads the render pass asked for (deduplicated in [`Self::tick`]).
    wanted_loads: RefCell<Vec<(String, ImageSource)>>,
    wanted_encodes: RefCell<Vec<(u64, Size, bool)>>,
    /// Bumped whenever a load finishes (captions learn pixel sizes).
    rev: Cell<u64>,
}

impl std::fmt::Debug for InlineImages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineImages")
            .field("inline", &self.inline)
            .field("mode", &self.mode)
            .field("images", &self.states.borrow().len())
            .field("encodings", &self.encodings.borrow().slots.len())
            .finish_non_exhaustive()
    }
}

impl Default for InlineImages {
    fn default() -> Self {
        Self {
            inline: true,
            mode: RenderMode::Placeholder,
            picker: None,
            worker: None,
            states: RefCell::new(HashMap::new()),
            refs: RefCell::new(HashMap::new()),
            masters: RefCell::new(MasterCache::default()),
            encodings: RefCell::new(EncodingCache::default()),
            wanted_loads: RefCell::new(Vec::new()),
            wanted_encodes: RefCell::new(Vec::new()),
            rev: Cell::new(0),
        }
    }
}

impl InlineImages {
    /// Starts drawing images with `picker` in `mode`, loading bytes as `fetch` says. Needs a
    /// tokio runtime (background jobs are spawned from [`Self::tick`]).
    pub fn init(&mut self, picker: Option<Picker>, mode: RenderMode, fetch: FetchConfig) {
        self.mode = if picker.is_some() {
            mode
        } else {
            RenderMode::Placeholder
        };
        self.picker = picker.clone();
        self.worker = picker.map(|picker| {
            let (results_tx, results_rx) = tokio::sync::mpsc::unbounded_channel();
            Worker {
                fetch: Arc::new(fetch),
                picker,
                results_tx,
                results_rx,
                permits: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_JOBS)),
            }
        });
    }

    /// Remembers an image the chat shows (looked up by [`Self::registered`]).
    pub fn register(&self, image: &ImageRef) {
        let mut refs = self.refs.borrow_mut();
        if !refs.contains_key(&image.key) {
            refs.insert(image.key.clone(), image.clone());
        }
    }

    /// An image registered by the chat.
    pub fn registered(&self, key: &str) -> Option<ImageRef> {
        self.refs.borrow().get(key).cloned()
    }

    /// `true` when the chat reserves thumbnail rows.
    pub fn thumbnails_enabled(&self) -> bool {
        self.inline && self.mode.draws_pixels()
    }

    /// Changes whenever a load finishes; part of the chat cache key.
    pub fn rev(&self) -> u64 {
        self.rev.get()
    }

    /// Original pixel size of a decoded image.
    pub fn dims(&self, key: &str) -> Option<(u32, u32)> {
        match self.states.borrow().get(key) {
            Some(LoadState::Ready { width, height, .. }) => Some((*width, *height)),
            _ => None,
        }
    }

    /// Load state of an image (`None`: never requested).
    pub fn load_state(&self, key: &str) -> Option<LoadState> {
        self.states.borrow().get(key).cloned()
    }

    /// Cell size of a thumbnail request: at most [`THUMB_MAX_COLS`] × [`THUMB_ROWS`].
    pub const fn thumb_size() -> Size {
        Size::new(THUMB_MAX_COLS, THUMB_ROWS)
    }

    /// The encoding of `image` fitted into `size` cells (scaled up to fill it when `upscale`,
    /// for the viewer), queueing the load or encode that is missing. Called from the render
    /// pass.
    pub(crate) fn drawable(&self, image: &ImageRef, size: Size, upscale: bool) -> Drawable {
        if !self.mode.draws_pixels() {
            return Drawable::Failed("image rendering is off".to_owned());
        }
        let state = self.states.borrow().get(&image.key).cloned();
        let hash = match state {
            None => {
                self.states
                    .borrow_mut()
                    .insert(image.key.clone(), LoadState::Loading);
                self.wanted_loads
                    .borrow_mut()
                    .push((image.key.clone(), image.source.clone()));
                return Drawable::Loading;
            }
            Some(LoadState::Loading) => return Drawable::Loading,
            Some(LoadState::Failed(err)) => return Drawable::Failed(err),
            Some(LoadState::Ready { hash, .. }) => hash,
        };
        let key = (hash, size.width, size.height, upscale);
        let status = match self.encodings.borrow().slots.get(&key) {
            Some(Encoding::Ready(protocol)) => Some(Ok(Arc::clone(protocol))),
            Some(Encoding::Pending) => return Drawable::Loading,
            Some(Encoding::Failed) => Some(Err(())),
            None => None,
        };
        match status {
            Some(Ok(protocol)) => {
                self.encodings.borrow_mut().touch(key);
                Drawable::Ready(protocol)
            }
            Some(Err(())) => Drawable::Failed("could not encode image".to_owned()),
            None => {
                self.encodings
                    .borrow_mut()
                    .insert(key, Encoding::Pending, MAX_ENCODINGS);
                self.wanted_encodes.borrow_mut().push((hash, size, upscale));
                Drawable::Loading
            }
        }
    }

    /// Applies finished background work and starts what the last frames asked for. Call
    /// once per event-loop iteration (inside the tokio runtime).
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        let Some(worker) = self.worker.as_mut() else {
            return false;
        };
        while let Ok(result) = worker.results_rx.try_recv() {
            changed = true;
            match result {
                JobResult::Loaded {
                    key,
                    hash,
                    image,
                    width,
                    height,
                } => {
                    self.masters
                        .borrow_mut()
                        .insert(hash, image, MASTER_BUDGET_BYTES);
                    self.states.borrow_mut().insert(
                        key,
                        LoadState::Ready {
                            hash,
                            width,
                            height,
                        },
                    );
                    self.rev.set(self.rev.get().wrapping_add(1));
                }
                JobResult::LoadFailed { key, error } => {
                    self.states
                        .borrow_mut()
                        .insert(key, LoadState::Failed(error));
                    self.rev.set(self.rev.get().wrapping_add(1));
                }
                JobResult::Encoded { key, protocol } => {
                    self.encodings.borrow_mut().insert(
                        key,
                        Encoding::Ready(Arc::from(protocol)),
                        MAX_ENCODINGS,
                    );
                }
                JobResult::EncodeFailed { key } => {
                    self.encodings
                        .borrow_mut()
                        .insert(key, Encoding::Failed, MAX_ENCODINGS);
                }
            }
        }

        let loads = std::mem::take(&mut *self.wanted_loads.borrow_mut());
        let mut seen = HashSet::new();
        for (key, source) in loads {
            if seen.insert(key.clone()) {
                spawn_job(worker, Job::Load { key, source });
            }
        }
        let encodes = std::mem::take(&mut *self.wanted_encodes.borrow_mut());
        for (hash, size, upscale) in encodes {
            let master = self.masters.borrow_mut().get(hash);
            match master {
                Some(image) => spawn_job(
                    worker,
                    Job::Encode {
                        hash,
                        image,
                        size,
                        upscale,
                    },
                ),
                None => {
                    // Dropped from the memory budget: decode again, then encode.
                    self.encodings.borrow_mut().slots.remove(&(
                        hash,
                        size.width,
                        size.height,
                        upscale,
                    ));
                    let stale: Vec<String> = self
                        .states
                        .borrow()
                        .iter()
                        .filter(
                            |(_, s)| matches!(s, LoadState::Ready { hash: h, .. } if *h == hash),
                        )
                        .map(|(k, _)| k.clone())
                        .collect();
                    for key in stale {
                        self.states.borrow_mut().remove(&key);
                    }
                    changed = true;
                }
            }
        }
        changed
    }

    /// Decodes `bytes` for `image` and encodes it at `sizes` on the calling thread (tests
    /// and snapshots, which need finished images without a runtime).
    #[cfg(test)]
    pub fn load_now(&mut self, image: &ImageRef, bytes: &[u8], sizes: &[(Size, bool)]) {
        let Some(picker) = self.picker.clone() else {
            return;
        };
        match decode_image(bytes) {
            Ok((decoded, width, height)) => {
                let hash = loader::content_hash(bytes);
                for (size, upscale) in sizes {
                    if let Ok(protocol) = loader::encode(&picker, decoded.clone(), *size, *upscale)
                    {
                        self.encodings.borrow_mut().insert(
                            (hash, size.width, size.height, *upscale),
                            Encoding::Ready(Arc::new(protocol)),
                            MAX_ENCODINGS,
                        );
                    }
                }
                self.masters
                    .borrow_mut()
                    .insert(hash, Arc::new(decoded), MASTER_BUDGET_BYTES);
                self.states.borrow_mut().insert(
                    image.key.clone(),
                    LoadState::Ready {
                        hash,
                        width,
                        height,
                    },
                );
            }
            Err(err) => {
                self.states
                    .borrow_mut()
                    .insert(image.key.clone(), LoadState::Failed(err));
            }
        }
        self.rev.set(self.rev.get().wrapping_add(1));
    }

    /// Installs a picker without a background pool (tests).
    #[cfg(test)]
    pub fn init_for_tests(&mut self, picker: Picker, mode: RenderMode) {
        self.picker = Some(picker);
        self.mode = mode;
    }

    /// Requests queued by the render pass (tests).
    #[cfg(test)]
    pub fn wanted_load_keys(&self) -> Vec<String> {
        self.wanted_loads
            .borrow()
            .iter()
            .map(|(k, _)| k.clone())
            .collect()
    }
}

fn spawn_job(worker: &Worker, job: Job) {
    let fetch = Arc::clone(&worker.fetch);
    let picker = worker.picker.clone();
    let tx = worker.results_tx.clone();
    let permits = Arc::clone(&worker.permits);
    tokio::spawn(async move {
        let Ok(_permit) = permits.acquire_owned().await else {
            return;
        };
        let result = loader::run_job(&fetch, picker, job).await;
        let _ = tx.send(result);
    });
}
