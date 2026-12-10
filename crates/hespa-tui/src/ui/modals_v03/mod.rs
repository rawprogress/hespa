//! Feature modal overlays: Inbox, Jobs, Create Job, Memory, War-Rooms, Audit,
//! Checkpoints/Rewind, Worktree Diff, Library, Tailscale Hosts, Knowledge, and Quota.

use hespa_proto::{
    EpistemicState, JobAction, JobDelivery, JobKind, JobRunOutcome, LibraryItemKind, ProposalStatus,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::widgets::{
    draw_hairline_h, draw_hairline_v, fill_surface, render_braille_sparkline, render_mini_gauge,
};
use super::{
    bot_name_for, centered_rect, format_compact_tokens, modal_block, modal_field, modal_hint,
    modal_selector, truncate,
};
use crate::markdown::{render_markdown_with_width, wrap_lines};

fn workspace_canvas_inner(frame: &mut Frame<'_>, area: Rect, t: &crate::theme::Theme) -> Rect {
    fill_surface(frame, area, t.bg);
    Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    }
}
use crate::app::{
    AppState, HostBrowseRow, HostsModalMode, InboxEntry, JOB_ACTION_CHOICES, JOB_DELIVERY_CHOICES,
    JOB_KIND_CHOICES, JobActionChoice, JobsModalMode, KnowledgeModalMode, LIBRARY_KIND_CHOICES,
    LibraryModalMode, MemoryModalMode, Modal, ROUTINE_PRESET_NAMES, RoomsModalMode,
    engine_short_tag,
};

mod hosts;
mod jobs;
mod knowledge;
mod library;
mod memory;
mod quota;
mod rooms;

use hosts::*;
pub(super) use jobs::*;
use knowledge::*;
use library::*;
use memory::*;
use quota::*;
use rooms::*;
