//! Keyboard handlers for the curated catalog (`Library → c`, `/catalog`) and the
//! onboarding recipe gallery (`/recipes`).

use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::ClientFrame;
use tokio::sync::mpsc;

use crate::app::{AppState, Focus, LibraryModalMode, Modal};

/// Opens the Library on its catalog tab and asks the daemon for live availability.
pub(super) async fn open_catalog(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Catalog { selected: 0 },
    };
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::ListLibrary).await;
        let _ = tx.send(ClientFrame::ListCatalog).await;
    }
}

/// Opens the recipe gallery for `bot_name` (`None` = active bot).
pub(super) async fn open_recipes(
    state: &mut AppState,
    bot_name: Option<String>,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.open_recipe_gallery(bot_name);
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::ListCatalog).await;
        let _ = tx.send(ClientFrame::ListJobs { bot_id: None }).await;
    }
}

/// Keys inside `LibraryModalMode::Catalog`. Esc (back to Browse) is handled by the
/// shared modal dispatcher.
pub(super) async fn handle_catalog_key(
    library_selected: usize,
    selected: usize,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let entries = state.catalog_view();
    let len = entries.len();
    let clamped = selected.min(len.saturating_sub(1));
    let set = |state: &mut AppState, sel: usize| {
        state.modal = Modal::Library {
            selected: library_selected,
            mode: LibraryModalMode::Catalog { selected: sel },
        };
    };
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => set(state, clamped.saturating_sub(1)),
        KeyCode::Down | KeyCode::Char('j') => {
            set(state, (clamped + 1).min(len.saturating_sub(1)));
        }
        KeyCode::Char('r') => {
            if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::ListCatalog).await;
            }
            state.status_banner = Some("Refreshing catalog…".to_owned());
        }
        KeyCode::Enter | KeyCode::Char('a') => {
            let Some(entry) = entries.get(clamped) else {
                return;
            };
            if entry.installed {
                state.status_banner = Some(format!(
                    "`{}` is already in the library — assign it with Space in the list",
                    entry.recipe.id
                ));
                return;
            }
            let missing_note = if entry.available {
                String::new()
            } else {
                let mut parts = Vec::new();
                parts.extend(entry.missing_bins.iter().map(|b| format!("bin:{b}")));
                parts.extend(entry.missing_env.iter().map(|e| format!("env:{e}")));
                format!(" (still missing {})", parts.join(", "))
            };
            if state.demo_mode || client_tx.is_none() {
                state.add_demo_catalog_item(entry);
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::AddCatalogRecipe {
                        recipe_id: entry.recipe.id.clone(),
                    })
                    .await;
                let _ = tx.send(ClientFrame::ListLibrary).await;
                let _ = tx.send(ClientFrame::ListLibraryMeta).await;
            }
            state.status_banner = Some(format!(
                "Added `{}` to the library{missing_note}",
                entry.recipe.id
            ));
        }
        KeyCode::Char('q') => state.modal = Modal::None,
        _ => {}
    }
}

/// Keys inside `Modal::RecipeGallery` (Esc closes via the shared dispatcher).
pub(super) async fn handle_recipe_gallery_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let recipes = state.gallery_view();
    let len = recipes.len();
    let Modal::RecipeGallery {
        bot_name,
        selected,
        picked,
    } = &mut state.modal
    else {
        return;
    };
    if picked.len() != len {
        picked.resize(len, false);
    }
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => {
            *selected = (*selected + 1).min(len.saturating_sub(1));
        }
        KeyCode::Char(' ') => {
            if let Some(p) = picked.get_mut(*selected) {
                *p = !*p;
            }
        }
        KeyCode::Char('q') => {
            state.modal = Modal::None;
            state.focus = Focus::Composer;
        }
        KeyCode::Enter => {
            let chosen: Vec<_> = recipes
                .iter()
                .zip(picked.iter())
                .filter(|(_, p)| **p)
                .map(|(e, _)| e.recipe.clone())
                .collect();
            let target_name = bot_name.clone();
            if chosen.is_empty() {
                state.modal = Modal::None;
                state.focus = Focus::Composer;
                return;
            }
            let Some((bot_id, bot_label)) = state.gallery_target_bot(target_name.as_deref()) else {
                state.status_banner = Some(match target_name {
                    Some(name) => format!("Waiting for bot `{name}` — try Enter again in a moment"),
                    None => "Select a bot first".to_owned(),
                });
                return;
            };
            let (kept, chosen): (Vec<_>, Vec<_>) = chosen
                .into_iter()
                .partition(|r| state.has_recipe_job(bot_id, &r.id));
            let names: Vec<String> = chosen.iter().map(|r| r.id.clone()).collect();
            for recipe in chosen {
                let spec = recipe.job_spec(bot_id);
                if state.demo_mode || client_tx.is_none() {
                    state.add_demo_job(spec);
                } else if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::CreateJob { spec }).await;
                }
            }
            let mut banner = if names.is_empty() {
                format!("No new routines for `{bot_label}`")
            } else {
                format!("Created routines for `{bot_label}`: {}", names.join(", "))
            };
            if !kept.is_empty() {
                let kept: Vec<String> = kept.into_iter().map(|r| r.id).collect();
                banner.push_str(&format!(" · already there: {}", kept.join(", ")));
            }
            state.status_banner = Some(banner);
            state.modal = Modal::None;
            state.focus = Focus::Composer;
        }
        _ => {}
    }
}
