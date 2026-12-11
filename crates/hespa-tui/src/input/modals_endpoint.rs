//! Keys of the endpoint bot form (`Modal::EndpointBot`) and the endpoint model switch
//! (`Modal::EndpointModels`).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{ClientFrame, SecretString};
use tokio::sync::mpsc;

use super::actions::{apply_bot_model, create_demo_bot_from_spec, slugify_folder};
use crate::app::endpoint_bots::{
    EndpointPicker, FIELD_KEY, FIELD_MODEL, FIELD_NAME, FIELD_RIGHTS, FIELD_URL, FIELD_WORKSPACE,
};
use crate::app::{AppState, Focus, Modal, PERMISSION_CHOICES};

/// What a picker key did.
enum PickerOutcome {
    None,
    Close,
    Pick(String),
    Refresh,
}

fn picker_key(
    key: &KeyEvent,
    picker: &mut EndpointPicker,
    filtered: &[usize],
    ids: &[String],
) -> PickerOutcome {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => PickerOutcome::Close,
        KeyCode::Char('r') if ctrl => PickerOutcome::Refresh,
        KeyCode::Up => {
            picker.selected = picker.selected.saturating_sub(1);
            PickerOutcome::None
        }
        KeyCode::Down => {
            if picker.selected + 1 < filtered.len() {
                picker.selected += 1;
            }
            PickerOutcome::None
        }
        KeyCode::PageUp => {
            picker.selected = picker.selected.saturating_sub(10);
            PickerOutcome::None
        }
        KeyCode::PageDown => {
            picker.selected = (picker.selected + 10).min(filtered.len().saturating_sub(1));
            PickerOutcome::None
        }
        KeyCode::Backspace => {
            picker.query.pop();
            picker.selected = 0;
            PickerOutcome::None
        }
        KeyCode::Char(c) if !ctrl => {
            picker.query.push(c);
            picker.selected = 0;
            PickerOutcome::None
        }
        KeyCode::Enter => match filtered.get(picker.selected).and_then(|i| ids.get(*i)) {
            Some(id) => PickerOutcome::Pick(id.clone()),
            // No match: the typed text is a custom model id.
            None if !picker.query.trim().is_empty() => {
                PickerOutcome::Pick(picker.query.trim().to_owned())
            }
            None => PickerOutcome::None,
        },
        _ => PickerOutcome::None,
    }
}

async fn send(client_tx: Option<&mpsc::Sender<ClientFrame>>, frame: Option<ClientFrame>) {
    if let (Some(tx), Some(frame)) = (client_tx, frame) {
        let _ = tx.send(frame).await;
    }
}

pub(super) async fn handle_endpoint_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if matches!(state.modal, Modal::EndpointModels { .. }) {
        handle_switch_key(key, state, client_tx).await;
        return;
    }
    let ids: Vec<String> = state
        .endpoint_models
        .models
        .iter()
        .map(|m| m.id.clone())
        .collect();
    let query = match &state.modal {
        Modal::EndpointBot(form) => form.picker.as_ref().map(|p| p.query.clone()),
        _ => return,
    };
    if let Some(query) = query {
        let filtered = state.filtered_endpoint_models(&query);
        let outcome = match &mut state.modal {
            Modal::EndpointBot(form) => match form.picker.as_mut() {
                Some(picker) => picker_key(&key, picker, &filtered, &ids),
                None => PickerOutcome::None,
            },
            _ => PickerOutcome::None,
        };
        match outcome {
            PickerOutcome::None => {}
            PickerOutcome::Close => {
                if let Modal::EndpointBot(form) = &mut state.modal {
                    form.picker = None;
                }
            }
            PickerOutcome::Pick(id) => {
                if let Modal::EndpointBot(form) = &mut state.modal {
                    form.model = id;
                    form.picker = None;
                    form.field = FIELD_RIGHTS;
                }
            }
            PickerOutcome::Refresh => {
                let frame = state.endpoint_models_request(true);
                send(client_tx, frame).await;
            }
        }
        return;
    }
    handle_form_key(key, state, client_tx).await;
}

async fn handle_switch_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let ids: Vec<String> = state
        .endpoint_models
        .models
        .iter()
        .map(|m| m.id.clone())
        .collect();
    let Modal::EndpointModels { picker, .. } = &state.modal else {
        return;
    };
    let filtered = state.filtered_endpoint_models(&picker.query.clone());
    let outcome = match &mut state.modal {
        Modal::EndpointModels { picker, .. } => picker_key(&key, picker, &filtered, &ids),
        _ => PickerOutcome::None,
    };
    match outcome {
        PickerOutcome::None => {}
        PickerOutcome::Close => {
            state.modal = Modal::None;
            state.focus = Focus::Composer;
        }
        PickerOutcome::Refresh => {
            let frame = state.endpoint_models_request(true);
            send(client_tx, frame).await;
        }
        PickerOutcome::Pick(id) => {
            state.modal = Modal::None;
            state.focus = Focus::Composer;
            apply_bot_model(Some(id), state, client_tx).await;
        }
    }
}

async fn handle_form_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let bots_dir = state.default_bots_dir.clone();
    let mut open_picker = false;
    let mut refresh = false;
    let mut submit = false;
    {
        let Modal::EndpointBot(form) = &mut state.modal else {
            return;
        };
        match key.code {
            KeyCode::Esc => {
                state.modal = Modal::None;
                state.focus = Focus::Composer;
                return;
            }
            KeyCode::Char('r') if ctrl => refresh = true,
            KeyCode::Tab | KeyCode::Down => form.next_field(),
            KeyCode::BackTab | KeyCode::Up => form.prev_field(),
            KeyCode::Enter if form.field == FIELD_MODEL => open_picker = true,
            KeyCode::Enter => submit = true,
            KeyCode::Left if form.field == FIELD_RIGHTS => {
                form.perm_idx =
                    (form.perm_idx + PERMISSION_CHOICES.len() - 1) % PERMISSION_CHOICES.len();
            }
            KeyCode::Right if form.field == FIELD_RIGHTS => {
                form.perm_idx = (form.perm_idx + 1) % PERMISSION_CHOICES.len();
            }
            KeyCode::Delete if form.field == FIELD_KEY && form.is_edit() => {
                form.api_key.clear();
                form.clear_key = !form.clear_key;
            }
            KeyCode::Backspace => match form.field {
                FIELD_NAME => {
                    form.name.pop();
                    if !form.workspace_custom {
                        form.workspace = bots_dir
                            .join(slugify_folder(&form.name))
                            .to_string_lossy()
                            .into_owned();
                    }
                }
                FIELD_WORKSPACE => {
                    form.workspace.pop();
                    form.workspace_custom = true;
                }
                FIELD_URL => {
                    form.base_url.pop();
                }
                FIELD_KEY => {
                    form.api_key.pop();
                }
                FIELD_MODEL => {
                    form.model.pop();
                }
                _ => {}
            },
            KeyCode::Char(c) if !ctrl => match form.field {
                FIELD_NAME => {
                    form.name.push(c);
                    if !form.workspace_custom {
                        form.workspace = bots_dir
                            .join(slugify_folder(&form.name))
                            .to_string_lossy()
                            .into_owned();
                    }
                }
                FIELD_WORKSPACE => {
                    form.workspace.push(c);
                    form.workspace_custom = true;
                }
                FIELD_URL => form.base_url.push(c),
                FIELD_KEY => {
                    form.api_key.push_str(&c.to_string());
                    form.clear_key = false;
                }
                FIELD_MODEL if c == ' ' && form.model.is_empty() => open_picker = true,
                FIELD_MODEL => form.model.push(c),
                _ => {}
            },
            _ => {}
        }
        if open_picker {
            form.picker = Some(EndpointPicker {
                query: form.model.clone(),
                selected: 0,
            });
        }
    }
    if open_picker || refresh {
        let base = match &state.modal {
            Modal::EndpointBot(form) => hespa_proto::normalize_base_url(&form.base_url).ok(),
            _ => None,
        };
        let stale = base.as_deref() != Some(state.endpoint_models.base_url.as_str())
            || state.endpoint_models.models.is_empty();
        if refresh || stale {
            let frame = state.endpoint_models_request(refresh);
            send(client_tx, frame).await;
        }
        return;
    }
    if submit {
        submit_form(state, client_tx).await;
    }
}

async fn submit_form(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    let Modal::EndpointBot(form) = &state.modal else {
        return;
    };
    let form = (**form).clone();
    if form.is_edit() {
        match state.build_endpoint_update(&form) {
            Ok((bot_id, spec, key)) => {
                if state.demo_mode || client_tx.is_none() {
                    if let Some(bot) = state.bots.iter_mut().find(|b| b.id == bot_id) {
                        if let Some(model) = spec.model.clone() {
                            bot.model = model;
                        }
                        if let Some(perm) = spec.permissions {
                            bot.permissions = perm;
                        }
                        if let Some(auth) = spec.auth_mode.clone() {
                            bot.auth_mode = auth;
                        }
                    }
                } else if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::UpdateBot { bot_id, spec }).await;
                    if let Some(api_key) = key {
                        let _ = tx.send(ClientFrame::SetBotApiKey { bot_id, api_key }).await;
                    }
                }
                state.status_banner = Some(format!("Saved endpoint bot `{}`", form.name));
                state.modal = Modal::None;
                state.focus = Focus::Composer;
            }
            Err(err) => state.status_banner = Some(err),
        }
        return;
    }
    let readiness = hespa_proto::endpoint_readiness(&state.engines);
    if readiness.blocks_creation() {
        // Never create a bot that cannot run: endpoint bots need OpenCode on PATH.
        state.status_banner = hespa_proto::readiness_message(
            "OpenCode (needed for endpoint bots)",
            readiness,
            Some(hespa_proto::OPENCODE_INSTALL_COMMAND),
        );
        return;
    }
    match state.build_endpoint_create(&form) {
        Ok((spec, key)) => {
            let bot_name = spec.name.clone();
            if let Some(tx) = client_tx.filter(|_| !state.demo_mode) {
                state.pending_bot_api_key = key.map(|k| (spec.name.clone(), k));
                let _ = tx.send(ClientFrame::CreateBot { spec }).await;
            } else {
                create_demo_bot_from_spec(state, spec);
            }
            state.modal = Modal::None;
            if form.onboarding {
                // Onboarding step 3: optional ready-made routines for the new bot.
                super::modals_catalog::open_recipes(state, Some(bot_name), client_tx).await;
            }
        }
        Err(err) => state.status_banner = Some(err),
    }
}

/// Pastes into the focused endpoint form field (or the picker search).
pub(super) fn paste_into_endpoint(state: &mut AppState, text: &str) {
    let bots_dir = state.default_bots_dir.clone();
    match &mut state.modal {
        Modal::EndpointBot(form) => {
            if let Some(picker) = form.picker.as_mut() {
                picker.query.push_str(text);
                picker.selected = 0;
                return;
            }
            match form.field {
                FIELD_NAME => {
                    form.name.push_str(text);
                    if !form.workspace_custom {
                        form.workspace = bots_dir
                            .join(slugify_folder(&form.name))
                            .to_string_lossy()
                            .into_owned();
                    }
                }
                FIELD_WORKSPACE => {
                    form.workspace.push_str(text);
                    form.workspace_custom = true;
                }
                FIELD_URL => form.base_url.push_str(text.trim()),
                FIELD_KEY => {
                    form.api_key.push_str(text.trim());
                    form.clear_key = false;
                }
                FIELD_MODEL => form.model.push_str(text.trim()),
                _ => {}
            }
        }
        Modal::EndpointModels { picker, .. } => {
            picker.query.push_str(text);
            picker.selected = 0;
        }
        _ => {}
    }
}

/// Sends a stored key for a bot created from the endpoint form, once it exists.
pub(crate) fn pending_key_frame(state: &mut AppState) -> Option<ClientFrame> {
    let (name, _) = state.pending_bot_api_key.as_ref()?;
    let bot_id = state.bots.iter().find(|b| &b.name == name)?.id;
    let (_, api_key): (String, SecretString) = state.pending_bot_api_key.take()?;
    Some(ClientFrame::SetBotApiKey { bot_id, api_key })
}
