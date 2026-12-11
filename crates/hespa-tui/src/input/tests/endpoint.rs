use super::*;
use hespa_proto::{AuthMode, SecretString};

async fn press(state: &mut AppState, code: KeyCode, tx: Option<&mpsc::Sender<ClientFrame>>) {
    handle_key(KeyEvent::new(code, KeyModifiers::NONE), state, tx).await;
}

async fn type_text(state: &mut AppState, text: &str, tx: Option<&mpsc::Sender<ClientFrame>>) {
    for c in text.chars() {
        press(state, KeyCode::Char(c), tx).await;
    }
}

#[tokio::test]
async fn demo_endpoint_form_picks_a_model_and_creates_the_bot() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let before = state.bots.len();
    state.open_create_endpoint_bot("", None);
    type_text(&mut state, "venice", None).await;
    press(&mut state, KeyCode::Tab, None).await; // workspace
    press(&mut state, KeyCode::Tab, None).await; // base url
    type_text(&mut state, "https://api.example.com/v1/", None).await;
    press(&mut state, KeyCode::Tab, None).await; // key
    type_text(&mut state, "sk-demo", None).await;
    press(&mut state, KeyCode::Tab, None).await; // model
    press(&mut state, KeyCode::Enter, None).await; // opens the picker (demo models)
    assert!(state.endpoint_models.models.len() >= 6);
    let Modal::EndpointBot(form) = &state.modal else {
        panic!("form closed");
    };
    assert!(form.picker.is_some());
    type_text(&mut state, "coder small", None).await;
    press(&mut state, KeyCode::Enter, None).await; // pick
    let Modal::EndpointBot(form) = &state.modal else {
        panic!("form closed");
    };
    assert!(form.picker.is_none());
    assert_eq!(form.model, "demo-coder-small");
    press(&mut state, KeyCode::Enter, None).await; // create

    assert_eq!(state.modal, Modal::None);
    assert_eq!(state.bots.len(), before + 1);
    let bot = state
        .bots
        .last()
        .cloned()
        .unwrap_or_else(|| panic!("no bot"));
    assert_eq!(bot.name, "venice");
    assert_eq!(bot.model.as_deref(), Some("demo-coder-small"));
    assert!(bot.openai_endpoint().is_some());
    assert!(matches!(
        &bot.auth_mode,
        AuthMode::CustomEndpoint { base_url, .. } if base_url == "https://api.example.com/v1"
    ));
}

#[tokio::test]
async fn endpoint_form_sends_create_then_key_and_never_puts_the_key_in_the_spec() {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    let (tx, mut rx) = mpsc::channel(8);
    state.open_create_endpoint_bot("remote", None);
    if let Modal::EndpointBot(form) = &mut state.modal {
        form.base_url = "http://localhost:1234/v1".to_owned();
        form.api_key = SecretString::new("sk-secret-value");
        form.model = "local-model".to_owned();
    }
    press(&mut state, KeyCode::Enter, Some(&tx)).await;
    let Some(ClientFrame::CreateBot { spec }) = rx.try_recv().ok() else {
        panic!("no create_bot frame");
    };
    let json = serde_json::to_string(&spec).unwrap_or_default();
    assert!(!json.contains("sk-secret-value"));
    assert!(matches!(
        &spec.auth_mode,
        AuthMode::CustomEndpoint { api_key_env, .. } if api_key_env.is_empty()
    ));
    assert!(state.pending_bot_api_key.is_some());
    assert!(!format!("{:?}", state.pending_bot_api_key).contains("sk-secret-value"));
}

#[tokio::test]
async fn demo_model_switch_lists_endpoint_models_and_applies_the_pick() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let idx = state
        .bots
        .iter()
        .position(|b| b.openai_endpoint().is_some())
        .unwrap_or_else(|| panic!("demo endpoint bot missing"));
    state.selected_bot_idx = idx;
    let bot = state.bots[idx].clone();
    state.open_endpoint_model_switch(&bot);
    assert!(matches!(state.modal, Modal::EndpointModels { .. }));
    type_text(&mut state, "reasoner", None).await;
    press(&mut state, KeyCode::Enter, None).await;
    assert_eq!(state.modal, Modal::None);
    assert_eq!(state.bots[idx].model.as_deref(), Some("demo-reasoner"));
}

#[test]
fn endpoint_form_renders_masked_key_and_tool_warning() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.open_create_endpoint_bot("venice", None);
    state.endpoint_models.base_url = "https://api.example.com/v1".to_owned();
    state.endpoint_models.models = crate::app::demo_endpoint_models();
    if let Modal::EndpointBot(form) = &mut state.modal {
        form.base_url = "https://api.example.com/v1".to_owned();
        form.api_key = SecretString::new("sk-very-secret");
        form.model = "demo-tiny".to_owned();
    }
    let backend = TestBackend::new(110, 34);
    let Ok(mut terminal) = Terminal::new(backend);
    let _ = terminal.draw(|f| ui::draw(f, &state));
    let out: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(!out.contains("sk-very-secret"));
    assert!(out.contains("••••"));
    assert!(out.contains("cannot call tools"));
}
