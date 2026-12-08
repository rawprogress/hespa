//! Keyboard input handler for `Modal::Playbooks` (full parity with Web PWA Playbooks).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::ClientFrame;
use tokio::sync::mpsc;

use crate::app::{AppState, Modal, PlaybookModalMode, PlaybookModalTab};

pub(super) async fn handle_playbooks_modal_key(
    tab: PlaybookModalTab,
    selected_row: usize,
    scroll: u16,
    mode: PlaybookModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mode {
        PlaybookModalMode::Reader {
            rel_path,
            scroll: r_scroll,
        } => match key.code {
            KeyCode::Esc => {
                state.playbook_doc = None;
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Reader {
                        rel_path,
                        scroll: r_scroll.saturating_add(1),
                    },
                };
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Reader {
                        rel_path,
                        scroll: r_scroll.saturating_sub(1),
                    },
                };
            }
            KeyCode::PageDown => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Reader {
                        rel_path,
                        scroll: r_scroll.saturating_add(12),
                    },
                };
            }
            KeyCode::PageUp => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Reader {
                        rel_path,
                        scroll: r_scroll.saturating_sub(12),
                    },
                };
            }
            _ => {}
        },
        PlaybookModalMode::NewPlaybook { mut name } => match key.code {
            KeyCode::Esc => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Backspace => {
                name.pop();
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::NewPlaybook { name },
                };
            }
            KeyCode::Enter => {
                let clean = name.trim().to_owned();
                if !clean.is_empty() {
                    if state.demo_mode {
                        state.active_playbook = Some(clean.clone());
                        state.status_banner = Some(format!("Initialized demo playbook `{clean}`"));
                    } else if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::InitPlaybook {
                                name: clean.clone(),
                            })
                            .await;
                        state.status_banner = Some(format!("Initializing playbook `{clean}`…"));
                    }
                }
                state.modal = Modal::Playbooks {
                    tab: PlaybookModalTab::Handbook,
                    selected_row: 0,
                    scroll: 0,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                name.push(c);
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::NewPlaybook { name },
                };
            }
            _ => {}
        },
        PlaybookModalMode::SearchInput {
            mut query,
            consult_mode,
        } => match key.code {
            KeyCode::Esc => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Tab => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::SearchInput {
                        query,
                        consult_mode: !consult_mode,
                    },
                };
            }
            KeyCode::Backspace => {
                query.pop();
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::SearchInput {
                        query,
                        consult_mode,
                    },
                };
            }
            KeyCode::Enter => {
                let q = query.trim().to_owned();
                if let Some(pb) = state.active_playbook.clone()
                    && !q.is_empty()
                {
                    if state.demo_mode {
                        if consult_mode {
                            state.playbook_consult = Some((
                                pb.clone(),
                                q.clone(),
                                "### Direct Answer\nDrop `std::sync::MutexGuard` before `.await` and use bounded `mpsc::channel(256)` [tokio-concurrency].".to_owned(),
                                Vec::new(),
                            ));
                        } else {
                            state.playbook_consult = None;
                            state.status_banner = Some(format!("Demo FTS5 search `{q}` in `{pb}`"));
                        }
                    } else if let Some(tx) = client_tx {
                        if consult_mode {
                            state.playbook_consult = None;
                            let _ = tx
                                .send(ClientFrame::ConsultPlaybook {
                                    playbook: pb.clone(),
                                    question: q,
                                    bot_id: None,
                                    lang: None,
                                    limit: Some(6),
                                })
                                .await;
                            state.status_banner = Some(format!("Consulting `{pb}`…"));
                        } else {
                            state.playbook_consult = None;
                            let _ = tx
                                .send(ClientFrame::SearchPlaybook {
                                    playbook: pb.clone(),
                                    query: q,
                                    limit: 12,
                                    context: true,
                                })
                                .await;
                        }
                    }
                }
                state.modal = Modal::Playbooks {
                    tab: PlaybookModalTab::Search,
                    selected_row: 0,
                    scroll: 0,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                query.push(c);
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::SearchInput {
                        query,
                        consult_mode,
                    },
                };
            }
            _ => {}
        },
        PlaybookModalMode::IngestInput {
            mut target,
            text_only,
            queue_only,
        } => match key.code {
            KeyCode::Esc => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Tab => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::IngestInput {
                        target,
                        text_only,
                        queue_only: !queue_only,
                    },
                };
            }
            KeyCode::Char('t') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::IngestInput {
                        target,
                        text_only: !text_only,
                        queue_only,
                    },
                };
            }
            KeyCode::Backspace => {
                target.pop();
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::IngestInput {
                        target,
                        text_only,
                        queue_only,
                    },
                };
            }
            KeyCode::Enter => {
                let tgt = target.trim().to_owned();
                if let Some(pb) = state.active_playbook.clone()
                    && !tgt.is_empty()
                {
                    if state.demo_mode {
                        if queue_only {
                            state.playbook_queue_lines.push(tgt.clone());
                            state.status_banner = Some(format!("Queued `{tgt}` in `{pb}`"));
                        } else {
                            state.status_banner =
                                Some(format!("Ingested `{tgt}` into `{pb}` (demo)"));
                        }
                    } else if let Some(tx) = client_tx {
                        if queue_only {
                            let _ = tx
                                .send(ClientFrame::AddPlaybookQueue {
                                    playbook: pb.clone(),
                                    targets: vec![tgt],
                                })
                                .await;
                            state.status_banner = Some(format!("Added source to `{pb}` queue"));
                        } else {
                            let _ = tx
                                .send(ClientFrame::IngestPlaybookSource {
                                    playbook: pb.clone(),
                                    target: tgt,
                                    bot_id: None,
                                    lang: None,
                                    vision: if text_only { Some(false) } else { None },
                                    text_only,
                                    max_frames: None,
                                })
                                .await;
                            state.status_banner = Some(format!("Started ingesting into `{pb}`…"));
                        }
                    }
                }
                state.modal = Modal::Playbooks {
                    tab: PlaybookModalTab::Ingest,
                    selected_row: 0,
                    scroll: 0,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                target.push(c);
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::IngestInput {
                        target,
                        text_only,
                        queue_only,
                    },
                };
            }
            _ => {}
        },
        PlaybookModalMode::ContributeInput {
            mut title,
            mut tags,
            mut stack,
            mut body,
            field,
        } => match key.code {
            KeyCode::Esc => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Tab | KeyCode::Down => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::ContributeInput {
                        title,
                        tags,
                        stack,
                        body,
                        field: (field + 1) % 4,
                    },
                };
            }
            KeyCode::BackTab | KeyCode::Up => {
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::ContributeInput {
                        title,
                        tags,
                        stack,
                        body,
                        field: (field + 3) % 4,
                    },
                };
            }
            KeyCode::Backspace => {
                match field {
                    0 => {
                        title.pop();
                    }
                    1 => {
                        tags.pop();
                    }
                    2 => {
                        stack.pop();
                    }
                    _ => {
                        body.pop();
                    }
                }
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::ContributeInput {
                        title,
                        tags,
                        stack,
                        body,
                        field,
                    },
                };
            }
            KeyCode::Enter => {
                let t_clean = title.trim().to_owned();
                let b_clean = body.trim().to_owned();
                if let Some(pb) = state.active_playbook.clone()
                    && !t_clean.is_empty()
                    && !b_clean.is_empty()
                {
                    let tag_vec: Vec<String> = tags
                        .split(',')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                    let stack_vec: Vec<String> = stack
                        .split(',')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if state.demo_mode {
                        state.status_banner = Some(format!("Saved note `{t_clean}` into `{pb}`"));
                    } else if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::ContributePlaybook {
                                playbook: pb.clone(),
                                title: t_clean,
                                body: b_clean,
                                tags: tag_vec,
                                stack: stack_vec,
                                skill_level: Some("intermediate".to_owned()),
                            })
                            .await;
                        state.status_banner = Some(format!("Saved contribution into `{pb}`"));
                    }
                }
                state.modal = Modal::Playbooks {
                    tab: PlaybookModalTab::Observations,
                    selected_row: 0,
                    scroll: 0,
                    mode: PlaybookModalMode::Browse,
                };
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                match field {
                    0 => title.push(c),
                    1 => tags.push(c),
                    2 => stack.push(c),
                    _ => body.push(c),
                }
                state.modal = Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    mode: PlaybookModalMode::ContributeInput {
                        title,
                        tags,
                        stack,
                        body,
                        field,
                    },
                };
            }
            _ => {}
        },
        PlaybookModalMode::Browse => {
            let row_count = match tab {
                PlaybookModalTab::Guides => state.playbook_guides.len(),
                PlaybookModalTab::Observations => state.playbook_observations.len(),
                PlaybookModalTab::Search => state.playbook_search_hits.len(),
                _ => 0,
            };
            match key.code {
                KeyCode::Char('1') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Handbook,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::Char('2') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Guides,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::Char('3') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Observations,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::Char('4') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Search,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::Char('5') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Ingest,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::Tab | KeyCode::Right => {
                    state.modal = Modal::Playbooks {
                        tab: tab.next(),
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::BackTab | KeyCode::Left => {
                    state.modal = Modal::Playbooks {
                        tab: tab.prev(),
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::Char('[') | KeyCode::Char(']') if state.playbooks.len() > 1 => {
                    let cur_idx = state
                        .active_playbook
                        .as_deref()
                        .and_then(|s| state.playbooks.iter().position(|p| p.slug == s))
                        .unwrap_or(0);
                    let next_idx = if key.code == KeyCode::Char(']') {
                        (cur_idx + 1) % state.playbooks.len()
                    } else {
                        (cur_idx + state.playbooks.len() - 1) % state.playbooks.len()
                    };
                    let next_slug = state.playbooks[next_idx].slug.clone();
                    state.active_playbook = Some(next_slug.clone());
                    state.playbook_doc = None;
                    state.playbook_consult = None;
                    state.playbook_search_hits.clear();
                    if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::GetPlaybook { name: next_slug }).await;
                    }
                    state.modal = Modal::Playbooks {
                        tab,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if row_count > 0 {
                        let next = (selected_row + 1).min(row_count.saturating_sub(1));
                        state.modal = Modal::Playbooks {
                            tab,
                            selected_row: next,
                            scroll,
                            mode: PlaybookModalMode::Browse,
                        };
                    } else {
                        state.modal = Modal::Playbooks {
                            tab,
                            selected_row,
                            scroll: scroll.saturating_add(1),
                            mode: PlaybookModalMode::Browse,
                        };
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if row_count > 0 {
                        state.modal = Modal::Playbooks {
                            tab,
                            selected_row: selected_row.saturating_sub(1),
                            scroll,
                            mode: PlaybookModalMode::Browse,
                        };
                    } else {
                        state.modal = Modal::Playbooks {
                            tab,
                            selected_row,
                            scroll: scroll.saturating_sub(1),
                            mode: PlaybookModalMode::Browse,
                        };
                    }
                }
                KeyCode::PageDown => {
                    state.modal = Modal::Playbooks {
                        tab,
                        selected_row,
                        scroll: scroll.saturating_add(10),
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::PageUp => {
                    state.modal = Modal::Playbooks {
                        tab,
                        selected_row,
                        scroll: scroll.saturating_sub(10),
                        mode: PlaybookModalMode::Browse,
                    };
                }
                KeyCode::Enter => {
                    let target_rel = match tab {
                        PlaybookModalTab::Guides => state
                            .playbook_guides
                            .get(selected_row)
                            .map(|g| g.rel_path.clone()),
                        PlaybookModalTab::Observations => state
                            .playbook_observations
                            .get(selected_row)
                            .map(|o| o.rel_path.clone()),
                        PlaybookModalTab::Search => state
                            .playbook_search_hits
                            .get(selected_row)
                            .map(|h| h.rel_path.clone()),
                        _ => None,
                    };
                    if let (Some(pb), Some(rel_path)) = (state.active_playbook.clone(), target_rel)
                    {
                        if state.demo_mode {
                            state.playbook_doc = Some((
                                pb,
                                rel_path.clone(),
                                format!("# {rel_path}\n\nDemo preview of `{rel_path}`."),
                            ));
                            state.modal = Modal::Playbooks {
                                tab,
                                selected_row,
                                scroll,
                                mode: PlaybookModalMode::Reader {
                                    rel_path,
                                    scroll: 0,
                                },
                            };
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::ReadPlaybookDoc {
                                    playbook: pb,
                                    rel_path,
                                })
                                .await;
                        }
                    }
                }
                KeyCode::Char('n') => {
                    state.modal = Modal::Playbooks {
                        tab,
                        selected_row,
                        scroll,
                        mode: PlaybookModalMode::NewPlaybook {
                            name: String::new(),
                        },
                    };
                }
                KeyCode::Char('/') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Search,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::SearchInput {
                            query: String::new(),
                            consult_mode: false,
                        },
                    };
                }
                KeyCode::Char('?') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Search,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::SearchInput {
                            query: String::new(),
                            consult_mode: true,
                        },
                    };
                }
                KeyCode::Char('i') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Ingest,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::IngestInput {
                            target: String::new(),
                            text_only: false,
                            queue_only: false,
                        },
                    };
                }
                KeyCode::Char('q') => {
                    state.modal = Modal::Playbooks {
                        tab: PlaybookModalTab::Ingest,
                        selected_row: 0,
                        scroll: 0,
                        mode: PlaybookModalMode::IngestInput {
                            target: String::new(),
                            text_only: false,
                            queue_only: true,
                        },
                    };
                }
                KeyCode::Char('c') => {
                    state.modal = Modal::Playbooks {
                        tab,
                        selected_row,
                        scroll,
                        mode: PlaybookModalMode::ContributeInput {
                            title: String::new(),
                            tags: String::new(),
                            stack: String::new(),
                            body: String::new(),
                            field: 0,
                        },
                    };
                }
                KeyCode::Char('s') => {
                    if let Some(pb) = state.active_playbook.clone() {
                        if state.demo_mode {
                            state.status_banner = Some(format!("Synthesized `{pb}` (demo)"));
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::SynthesizePlaybook {
                                    playbook: pb.clone(),
                                    topic: None,
                                    bot_id: None,
                                    lang: None,
                                    min_guide_sources: Some(2),
                                })
                                .await;
                            state.status_banner = Some(format!("Synthesizing `{pb}`…"));
                        }
                    }
                }
                KeyCode::Char('r') => {
                    if let Some(pb) = state.active_playbook.clone() {
                        if state.demo_mode {
                            state.status_banner =
                                Some(format!("Processed queue for `{pb}` (demo)"));
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::RunPlaybookQueue {
                                    playbook: pb.clone(),
                                    bot_id: None,
                                    lang: None,
                                    synthesize_after: true,
                                })
                                .await;
                            state.status_banner = Some(format!("Running queue for `{pb}`…"));
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
