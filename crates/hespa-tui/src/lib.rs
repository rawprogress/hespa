//! Ratatui TUI client for Hespa with resilient auto-reconnecting WebSocket sync,
//! clickable top-bar quick navigation, clickable composer status strip pills,
//! individual clickable tool cards & thought blocks, live grouped `/` autocomplete,
//! 2-step guided onboarding, structured Main Menu, Git-worktree threads,
//! session forking, image attachments, Tailscale hosts, bi-temporal memory,
//! war-rooms, live audit trail, bracketed paste, and 100% macOS-native ergonomics.

pub mod app;
pub mod fx;
pub mod images;
pub mod input;
pub mod markdown;
pub mod qr;
pub mod theme;
pub mod ui;
pub mod ws;

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, EventStream, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use crossterm::{execute, queue};
use futures_util::StreamExt;
use hespa_proto::{ClientFrame, ServerFrame};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use crate::app::AppState;
use crate::theme::Theme;
use crate::ws::{WsEvent, spawn_ws_supervisor};

pub use input::{handle_key, handle_mouse, handle_paste};
pub use ws::{RECONNECT_BACKOFF_MS, reconnect_delay_ms};

#[derive(Debug, Error)]
pub enum TuiError {
    #[error("terminal I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("WebSocket connection failed: {0}")]
    Ws(#[from] tokio_tungstenite::tungstenite::Error),
}

/// Optional callback invoked if the theme changes (retained for CLI config compatibility).
pub type ThemeChangeHook = Arc<dyn Fn(&str) + Send + Sync>;

/// Configuration for running the Hespa TUI.
#[derive(Clone)]
pub struct TuiConfig {
    pub ws_url: String,
    pub theme: Theme,
    pub demo_mode: bool,
    pub default_bots_dir: PathBuf,
    pub on_theme_change: Option<ThemeChangeHook>,
    /// Play the 4-phase `HESPA` startup intro animation morphing into the workspace.
    pub show_intro: bool,
    /// Enable smooth 60 FPS animations, sweeps, scrims, and shimmers.
    pub animations_enabled: bool,
    /// `[tui] inline_images`: thumbnails in the chat (else one metadata line per image).
    pub inline_images: bool,
    /// `[tui] image_protocol`: how image pixels are drawn (`auto` asks the terminal).
    pub image_protocol: hespa_proto::TuiImageProtocol,
}

impl std::fmt::Debug for TuiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TuiConfig")
            .field("ws_url", &self.ws_url)
            .field("theme", &self.theme.name)
            .field("demo_mode", &self.demo_mode)
            .field("default_bots_dir", &self.default_bots_dir)
            .field("show_intro", &self.show_intro)
            .field("animations_enabled", &self.animations_enabled)
            .field("inline_images", &self.inline_images)
            .field("image_protocol", &self.image_protocol)
            .finish()
    }
}

/// How long quitting waits for the daemon connection to flush and close.
const WS_SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Runs the interactive Ratatui event loop until the user quits.
pub async fn run_tui(config: TuiConfig) -> Result<(), TuiError> {
    let mut state = AppState::new(config.theme, config.demo_mode, config.default_bots_dir);
    state.motion.animations_enabled = config.animations_enabled;
    if config.show_intro && config.animations_enabled {
        state.start_intro();
    }
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let (client_tx, mut ws_rx, ws_task) = if config.demo_mode {
        (None, None, None)
    } else {
        let (out_tx, out_rx) = mpsc::channel::<ClientFrame>(128);
        let (ev_tx, ev_rx) = mpsc::channel::<WsEvent>(256);
        let task = spawn_ws_supervisor(config.ws_url.clone(), out_rx, ev_tx, shutdown_rx);
        (Some(out_tx), Some(ev_rx), Some(task))
    };

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    // Focus reports let the TUI repaint fully when the window comes back: the terminal may
    // have cleared its screen in the meantime (menu or shortcut) without telling the app.
    // Terminals without focus reporting ignore the request.
    let _ = execute!(stdout, EnableFocusChange);
    // Ask terminals that support it (kitty keyboard protocol: kitty, Ghostty, WezTerm, iTerm2,
    // Alacritty, foot, recent VS Code) to report modifiers on Enter, so Shift+Enter can insert
    // a newline. Other terminals keep working; Alt+Enter, Ctrl+J and `\`+Enter cover them.
    let keyboard_enhanced = matches!(
        crossterm::terminal::supports_keyboard_enhancement(),
        Ok(true)
    ) && execute!(
        stdout,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
    .is_ok();
    // Ask the terminal for graphics support and its cell size before anything reads stdin
    // (the event stream starts in `event_loop`).
    let (picker, image_mode) = images::detect_picker(config.image_protocol, state.color_caps);
    state.images.inline = config.inline_images;
    state.images.init(
        picker,
        image_mode,
        images::FetchConfig::for_daemon(&config.ws_url, config.demo_mode),
    );
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = event_loop(
        &mut terminal,
        &mut state,
        client_tx.as_ref(),
        &mut ws_rx,
        config.on_theme_change.as_ref(),
    )
    .await;

    let _ = shutdown_tx.send(true);
    if keyboard_enhanced {
        let _ = execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags);
    }
    let _ = disable_raw_mode();
    let _ = execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange
    );
    let _ = terminal.show_cursor();

    // Let the supervisor send the frames still queued (the last action before quitting) and
    // close with a handshake; it gives up on its own after `CLOSE_WAIT`.
    if let Some(task) = ws_task {
        let abort = task.abort_handle();
        if tokio::time::timeout(WS_SHUTDOWN_WAIT, task).await.is_err() {
            abort.abort();
        }
    }

    res
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
    ws_rx: &mut Option<mpsc::Receiver<WsEvent>>,
    on_theme_change: Option<&ThemeChangeHook>,
) -> Result<(), TuiError> {
    let mut term_events = EventStream::new();
    let mut mouse_captured = state.mouse_capture_enabled;
    let mut last_theme_name = state.theme.name.clone();
    let mut last_frame = Instant::now();
    let mut spinner_accum_ms: u64 = 0;

    loop {
        if state.theme.name != last_theme_name {
            last_theme_name = state.theme.name.clone();
            notify_theme_change(&last_theme_name, on_theme_change);
        }

        if let Ok(sz) = terminal.size()
            && (sz.width < 24 || sz.height < 10)
        {
            state.skip_intro();
        }

        if state.mouse_capture_enabled != mouse_captured {
            mouse_captured = state.mouse_capture_enabled;
            if mouse_captured {
                let _ = execute!(terminal.backend_mut(), EnableMouseCapture);
            } else {
                let _ = execute!(terminal.backend_mut(), DisableMouseCapture);
            }
        }

        // A newly arrived prompt takes keyboard focus when the user is not typing.
        state.auto_focus_new_prompt(Instant::now());

        // Finished image loads/encodes in, newly wanted ones out (never blocks).
        state.images.tick();

        // Flicker-free atomic frame paint via DECSET 2026 Synchronized Output.
        let _ = queue!(terminal.backend_mut(), BeginSynchronizedUpdate);
        render_frame(terminal, state)?;
        let _ = queue!(terminal.backend_mut(), EndSynchronizedUpdate);
        let _ = terminal.backend_mut().flush();

        let frame_interval = if state.needs_high_fps() {
            Duration::from_millis(16) // ~60 FPS during active animations / streaming
        } else {
            Duration::from_millis(120) // calm idle cadence (~0% CPU)
        };

        // Mission Control polls while visible (checked every loop so a busy event
        // stream cannot starve it).
        if let Some(tx) = client_tx
            && state.take_mission_refresh_due(Instant::now())
        {
            let _ = tx.send(ClientFrame::ListRunning).await;
        }

        // Endpoint model list wanted by the `/model` switch of an endpoint bot.
        if let Some(tx) = client_tx
            && let Some(frame) = state.take_endpoint_models_request()
        {
            let _ = tx.send(frame).await;
        }

        // Older history wanted by a scroll to the top or a search jump.
        if let Some(tx) = client_tx
            && let Some(frame) = state.take_history_request()
        {
            let _ = tx.send(frame).await;
        }

        tokio::select! {
            _ = tokio::time::sleep(frame_interval) => {
                let dt_ms = last_frame.elapsed().as_millis().min(250) as u64;
                last_frame = Instant::now();
                state.advance_motion(dt_ms);
                // A drag held above / below the chat keeps scrolling the selection.
                state.autoscroll_chat_selection(Instant::now());
                spinner_accum_ms = spinner_accum_ms.saturating_add(dt_ms);
                if spinner_accum_ms >= 90 {
                    state.tick = state.tick.wrapping_add(1);
                    spinner_accum_ms %= 90;
                }
                if state.devices_poll_due(Instant::now())
                    && let Some(tx) = client_tx
                {
                    let _ = tx.send(ClientFrame::ListWebSessions).await;
                }
            }
            maybe_ev = term_events.next() => {
                let dt_ms = last_frame.elapsed().as_millis().min(250) as u64;
                last_frame = Instant::now();
                if dt_ms > 0 {
                    state.advance_motion(dt_ms);
                }
                match maybe_ev {
                    Some(Ok(Event::Key(key))) => {
                        if handle_key(key, state, client_tx).await {
                            break;
                        }
                    }
                    Some(Ok(Event::Paste(text))) => {
                        handle_paste(&text, state);
                    }
                    Some(Ok(Event::Mouse(mouse))) => {
                        handle_mouse(mouse, state, client_tx).await;
                    }
                    Some(Ok(ev)) => note_terminal_event(&ev, state),
                    Some(Err(err)) => return Err(TuiError::Io(err)),
                    None => break,
                }
            }
            maybe_ws = async {
                match ws_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let dt_ms = last_frame.elapsed().as_millis().min(250) as u64;
                last_frame = Instant::now();
                if dt_ms > 0 {
                    state.advance_motion(dt_ms);
                }
                match maybe_ws {
                    Some(WsEvent::Connected) => {
                        state.connected = true;
                        state.status_banner = None;
                        if let Some(tx) = client_tx {
                            if let Some((host_name, _, sid)) = state.active_remote.clone() {
                                let after_seq = state.last_seq_for_session(sid);
                                let _ = tx.send(ClientFrame::RemoteSubscribe {
                                    host_name,
                                    session_id: sid,
                                    after_seq,
                                    tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                                }).await;
                            } else if let Some(sid) = state.selected_session_id {
                                let after_seq = state.last_seq_for_session(sid);
                                let _ = tx.send(ClientFrame::Subscribe {
                                    session_id: sid,
                                    after_seq,
                                    tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                                }).await;
                            }
                        }
                    }
                    Some(WsEvent::Reconnecting { attempt, delay_ms }) => {
                        state.connected = false;
                        let secs = delay_ms as f64 / 1000.0;
                        state.status_banner = Some(format!(
                            "Reconnecting (attempt {attempt}, {secs:.1}s)…"
                        ));
                    }
                    Some(WsEvent::Frame(boxed_frame)) => {
                        let frame = *boxed_frame;
                        let prev_sid = state.selected_session_id;
                        let prev_remote_sid = state.active_remote.as_ref().map(|(_, _, sid)| *sid);
                        let is_bots_list = matches!(frame, ServerFrame::Bots { .. });
                        let is_bot_created = matches!(frame, ServerFrame::BotCreated { .. });
                        let is_sessions_list = matches!(frame, ServerFrame::Sessions { .. });
                        let is_session_updated = matches!(frame, ServerFrame::SessionUpdated { .. });
                        let is_hosts_list = matches!(frame, ServerFrame::Hosts { .. });
                        // Engine limits and costs change with every turn.
                        let is_turn_complete = matches!(
                            &frame,
                            ServerFrame::Event { event }
                                if matches!(event.payload, hespa_proto::EventPayload::TurnComplete { .. })
                        );
                        state.apply_server_frame(frame);

                        if let Some(tx) = client_tx {
                            if is_turn_complete {
                                let _ = tx.send(ClientFrame::GetQuotaStats).await;
                            }
                            if is_hosts_list
                                && let Some((pending_name, auth_env)) =
                                    state.pending_host_auth.clone()
                                && let Some(host) =
                                    state.hosts.iter().find(|h| h.name == pending_name)
                            {
                                state.pending_host_auth = None;
                                let _ = tx
                                    .send(ClientFrame::SetHostAuth {
                                        host_id: host.id,
                                        auth_token_env: Some(auth_env),
                                    })
                                    .await;
                            }
                            if is_bot_created
                                && let Some(frame) = input::pending_key_frame(state)
                            {
                                let _ = tx.send(frame).await;
                            }
                            if is_bots_list {
                                for b in &state.bots {
                                    let _ = tx.send(ClientFrame::ListSessions { bot_id: b.id }).await;
                                }
                            }
                            if let Some((host_name, _, sid)) = state.active_remote.clone()
                                && prev_remote_sid != Some(sid)
                            {
                                let after_seq = state.last_seq_for_session(sid);
                                let _ = tx.send(ClientFrame::RemoteSubscribe {
                                    host_name,
                                    session_id: sid,
                                    after_seq,
                                    tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                                }).await;
                            }
                            if state.active_remote.is_none()
                                && (is_sessions_list || is_bot_created || is_session_updated || prev_sid != state.selected_session_id)
                                && let Some(sid) = state.selected_session_id
                                && prev_sid != Some(sid)
                            {
                                if let Some(old_sid) = prev_sid {
                                    let _ = tx.send(ClientFrame::Unsubscribe { session_id: old_sid }).await;
                                }
                                let after_seq = state.last_seq_for_session(sid);
                                let _ = tx.send(ClientFrame::Subscribe {
                                    session_id: sid,
                                    after_seq,
                                    tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                                }).await;
                                let _ = tx.send(ClientFrame::MarkRead { session_id: sid }).await;
                            }
                        }
                    }
                    None => {
                        state.connected = false;
                        state.status_banner = Some("Daemon disconnected".to_owned());
                        *ws_rx = None;
                    }
                }
            }
        }
    }

    if state.theme.name != last_theme_name {
        last_theme_name = state.theme.name.clone();
        notify_theme_change(&last_theme_name, on_theme_change);
    }

    Ok(())
}

/// Draws one frame. A pending full-repaint request first clears the screen and ratatui's
/// previous buffer, so every cell is written again instead of only the ones that changed.
pub fn render_frame<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    state: &mut AppState,
) -> Result<(), B::Error> {
    if state.take_full_redraw() {
        terminal.clear()?;
    }
    terminal.draw(|f| ui::draw(f, state))?;
    // A search jump resolved while drawing: apply its scroll offset and notice.
    state.apply_chat_jump_results();
    Ok(())
}

/// Reacts to terminal events that are not input: regaining focus or a resize may follow a
/// screen wipe the app was not told about (e.g. the terminal's clear-screen shortcut), so
/// both repaint every cell on the next frame.
pub fn note_terminal_event(event: &Event, state: &mut AppState) {
    if matches!(event, Event::FocusGained | Event::Resize(..)) {
        state.request_full_redraw();
    }
}

/// Invokes the optional theme-change persistence hook when `state.theme.name` changes.
pub fn notify_theme_change(theme_name: &str, hook: Option<&ThemeChangeHook>) {
    if let Some(cb) = hook {
        cb(theme_name);
    }
}
