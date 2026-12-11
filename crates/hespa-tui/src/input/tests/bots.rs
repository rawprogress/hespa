use super::*;

#[tokio::test]
async fn onboarding_two_step_flow_creates_bot_and_lands_in_chat() {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    state.open_onboarding();
    assert!(matches!(state.modal, Modal::Onboarding { step: 0, .. }));

    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(matches!(state.modal, Modal::Onboarding { step: 1, .. }));

    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;

    // Step 3 (recipe gallery) is optional: Esc skips it.
    assert!(matches!(state.modal, Modal::RecipeGallery { .. }));
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.modal, Modal::None);
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.bots.len(), 1);
    assert_eq!(state.bots[0].name, "main");
    assert_eq!(state.bots[0].engine, hespa_proto::EngineKind::Codex);
    assert!(state.selected_session_id.is_some());
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn catalog_add_in_demo_mode_records_library_item_once() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let before = state.library_items.len();
    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Catalog { selected: 0 },
    };
    for _ in 0..2 {
        handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut state,
            None,
        )
        .await;
    }
    assert_eq!(state.library_items.len(), before + 1);
    assert!(state.library_items.iter().any(|i| i.name == "github"));
    let github = state
        .catalog_view()
        .into_iter()
        .find(|e| e.recipe.id == "github")
        .unwrap();
    assert!(github.installed);
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn recipe_gallery_creates_picked_routines_for_the_target_bot() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let bot = state.bots[0].clone();
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    super::super::modals_catalog::open_recipes(&mut state, Some(bot.name.clone()), Some(&tx)).await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListCatalog)));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListJobs { bot_id: None })
    ));
    // Pick the first and third recipe, then create.
    for code in [
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Enter,
    ] {
        handle_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    let mut names = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        if let ClientFrame::CreateJob { spec } = frame {
            assert_eq!(spec.bot_id, bot.id);
            names.push(spec.name);
        }
    }
    assert_eq!(names, vec!["morning-briefing", "dependency-audit"]);
    assert!(matches!(state.modal, Modal::None));

    // Enter with nothing picked just closes; an unknown bot keeps the dialog open.
    state.open_recipe_gallery(Some("not-yet-created".to_owned()));
    for code in [KeyCode::Char(' '), KeyCode::Enter] {
        handle_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    assert!(matches!(state.modal, Modal::RecipeGallery { .. }));
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("Waiting for bot"))
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn onboarding_submit_opens_recipe_gallery_for_the_new_bot() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.open_onboarding();
    if let Modal::Onboarding { step, .. } = &mut state.modal {
        *step = 1;
    }
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::RecipeGallery { bot_name: Some(ref n), .. } if n == "main"
    ));
    // Demo flow: pick the first recipe and create it on the new demo bot.
    for code in [KeyCode::Char(' '), KeyCode::Enter] {
        handle_key(KeyEvent::new(code, KeyModifiers::NONE), &mut state, None).await;
    }
    let bot_id = state.bots.iter().find(|b| b.name == "main").unwrap().id;
    let count = |state: &AppState| {
        state
            .jobs
            .iter()
            .filter(|j| j.bot_id == bot_id && j.name == "morning-briefing")
            .count()
    };
    assert_eq!(count(&state), 1);
    // Picking the same recipe again keeps the existing routine.
    state.open_recipe_gallery(Some("main".to_owned()));
    for code in [KeyCode::Char(' '), KeyCode::Enter] {
        handle_key(KeyEvent::new(code, KeyModifiers::NONE), &mut state, None).await;
    }
    assert_eq!(count(&state), 1);
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("already there: morning-briefing"))
    );
}

#[tokio::test]
async fn switching_engine_in_new_bot_and_edit_bot_resets_model_idx_to_default() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel(16);

    // 1. NewBot modal: select a Claude model (model_idx > 0), then cycle engine -> resets model_idx to 0
    state.open_create_bot_modal();
    if let Modal::CreateBot {
        engine_idx,
        model_idx,
        field,
        ..
    } = &mut state.modal
    {
        *engine_idx = 0; // ClaudeCode
        *model_idx = 2; // sonnet
        *field = 2; // Engine selector
    }
    handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::CreateBot {
            engine_idx: 1,
            model_idx: 0,
            ..
        }
    ));

    // 2. EditBot modal: bot on ClaudeCode with custom model -> preserves custom model on open,
    //    then cycling engine_idx resets model_idx = 0 and sends model: Some(None) on save.
    state.modal = Modal::None;
    state.bots[0].model = Some("claude-custom-override".to_owned());
    assert!(state.open_edit_bot_modal());
    let custom_choices_len = state
        .models_for_edit_bot(
            EngineKind::ClaudeCode,
            EngineKind::ClaudeCode,
            Some("claude-custom-override"),
        )
        .len();
    assert!(matches!(
        state.modal,
        Modal::EditBot {
            engine_idx: 0,
            model_idx,
            model_touched: false,
            ..
        } if model_idx == custom_choices_len - 1
    ));

    // Cycle engine from ClaudeCode (0) -> Left wraps to ACP agent (3) -> Antigravity (2),
    // resetting model_idx to 0
    for _ in 0..2 {
        handle_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    assert!(matches!(
        state.modal,
        Modal::EditBot {
            engine_idx: 2,
            model_idx: 0,
            model_touched: true,
            ..
        }
    ));

    // Saving EditBot emits UpdateBot with Antigravity + model reset to None (default)
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.engine == Some(EngineKind::Antigravity) && spec.model == Some(None)
    ));
}

#[tokio::test]
async fn slash_evolve_opens_evolution_modal_and_dispatches_all_actions() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let bot_id = state.bots[0].id;
    let cand_id = state.evolution_candidates[0].id;
    let camp_id = state.evolution_campaigns[0].id;
    let var_id = state.evolution_variants[0].id;
    let (tx, mut rx) = mpsc::channel(32);

    // `/evolve` opens Modal::Evolution and sends ListEvolution + GetAutoConfirm
    state.composer_set("/evolve");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Evolution {
            tab: crate::app::EvolutionTab::Skills,
            creating: false,
            ..
        }
    ));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListEvolution)));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::GetAutoConfirm)));

    // `m` -> MineFriction, `e` -> EvolveBot, `a` -> Promote, `x` -> Reject, `r` -> Rollback
    for (ch, check) in [
        ('m', "mine"),
        ('e', "evolve"),
        ('a', "promote"),
        ('x', "reject"),
        ('r', "rollback"),
    ] {
        handle_key(
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
        match (check, rx.try_recv()) {
            ("mine", Ok(ClientFrame::MineFriction { bot_id: None })) => {}
            ("evolve", Ok(ClientFrame::EvolveBot { bot_id: bid })) if bid == bot_id => {}
            ("promote", Ok(ClientFrame::PromoteEvolutionCandidate { candidate_id }))
                if candidate_id == cand_id => {}
            ("reject", Ok(ClientFrame::RejectEvolutionCandidate { candidate_id }))
                if candidate_id == cand_id => {}
            ("rollback", Ok(ClientFrame::RollbackEvolutionCandidate { candidate_id }))
                if candidate_id == cand_id => {}
            other => panic!("unexpected frame for {check}: {other:?}"),
        }
    }

    // Switch to Archive tab (`2`), step campaign (`s`), move to variant (`Down`) and discard (`d`)
    handle_key(
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Evolution {
            tab: crate::app::EvolutionTab::Archive,
            ..
        }
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::StepEvolutionCampaign { campaign_id }) if campaign_id == camp_id
    ));

    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::DiscardEvolutionVariant { variant_id }) if variant_id == var_id
    ));

    // `n` opens inline New Campaign form; `Esc` cancels form without closing modal
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Evolution { creating: true, .. }
    ));
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Evolution {
            creating: false,
            ..
        }
    ));
}

#[tokio::test]
async fn acp_agent_field_cycles_presets_accepts_commands_and_requires_an_agent() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel(16);
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // New Bot: switch the engine to `ACP agent` (last choice); the agent field appears
    // pre-filled with the first installed preset.
    state.open_create_bot_modal();
    if let Modal::CreateBot { name, field, .. } = &mut state.modal {
        name.push_str("coder2");
        *field = 2;
    }
    handle_key(key(KeyCode::Left), &mut state, Some(&tx)).await;
    let acp_idx = state
        .visible_engine_choices(None)
        .iter()
        .position(|k| *k == EngineKind::Acp)
        .expect("acp engine choice");
    if let Modal::CreateBot { engine_idx, .. } = &mut state.modal {
        *engine_idx = acp_idx;
    }
    assert!(matches!(
        &state.modal,
        Modal::CreateBot { acp_agent, .. } if acp_agent == "agy"
    ));
    let popup = draw_frame(100, 34, &state);
    assert!(popup.contains("ACP agent"));
    assert!(popup.contains("preset · agy acp"));

    // Tab to the agent field (6) and cycle presets with ←/→.
    for _ in 0..4 {
        handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    }
    assert!(matches!(state.modal, Modal::CreateBot { field: 6, .. }));
    handle_key(key(KeyCode::Right), &mut state, Some(&tx)).await;
    assert!(matches!(
        &state.modal,
        Modal::CreateBot { acp_agent, .. } if acp_agent == "opencode"
    ));

    // Clearing the field blocks submit with a hint; a typed command line is accepted.
    if let Modal::CreateBot { acp_agent, .. } = &mut state.modal {
        acp_agent.clear();
    }
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::CreateBot { .. }));
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("ACP agent required"))
    );
    for c in "my-agent --acp".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::CreateBot { spec }) => {
            assert_eq!(spec.engine, EngineKind::Acp);
            let acp = spec.acp.expect("acp config");
            assert_eq!(acp.command, "my-agent");
            assert_eq!(acp.args, ["--acp"]);
            assert!(acp.preset.is_none());
        }
        other => panic!("expected CreateBot, got {other:?}"),
    }

    // Edit Bot on the demo ACP bot shows its preset and saves it unchanged.
    let coder_idx = state
        .bots
        .iter()
        .position(|b| b.engine == EngineKind::Acp)
        .expect("demo acp bot");
    state.selected_bot_idx = coder_idx;
    state.selected_session_id = state
        .sessions_by_bot
        .get(&state.bots[coder_idx].id)
        .and_then(|s| s.first())
        .map(|s| s.id);
    assert!(state.open_edit_bot_modal());
    assert!(matches!(
        &state.modal,
        Modal::EditBot { acp_agent, .. } if acp_agent == "opencode"
    ));
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.acp.as_ref().and_then(|a| a.preset.as_deref()) == Some("opencode")
    ));
}

#[tokio::test]
async fn edit_bot_profile_field_exists_for_antigravity_only() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let (tx, mut rx) = mpsc::channel(8);
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // Demo data: the Antigravity bot opts into the isolated profile.
    let agy_idx = state
        .bots
        .iter()
        .position(|b| b.engine == EngineKind::Antigravity)
        .unwrap();
    assert_eq!(state.bots[agy_idx].isolated_profile, Some(true));
    state.selected_bot_idx = agy_idx;
    assert!(state.open_edit_bot_modal());
    assert!(matches!(state.modal, Modal::EditBot { profile_idx: 1, .. }));
    // Field 7 is the profile selector: → cycles isolated → shared.
    for _ in 0..7 {
        handle_key(key(KeyCode::Tab), &mut state, None).await;
    }
    assert!(matches!(state.modal, Modal::EditBot { field: 7, .. }));
    handle_key(key(KeyCode::Right), &mut state, None).await;
    assert!(matches!(state.modal, Modal::EditBot { profile_idx: 2, .. }));
    // Typing does not go anywhere on the selector.
    handle_key(key(KeyCode::Char('x')), &mut state, None).await;
    assert_eq!(
        state
            .build_update_bot_spec()
            .map(|(_, s)| s.isolated_profile),
        Some(Some(Some(false)))
    );

    // Demo mode applies the setting locally.
    handle_key(key(KeyCode::Enter), &mut state, None).await;
    assert_eq!(state.bots[agy_idx].isolated_profile, Some(false));

    // Live mode sends it in UpdateBot; → wraps back to "default (config)".
    state.demo_mode = false;
    assert!(state.open_edit_bot_modal());
    if let Modal::EditBot { field, .. } = &mut state.modal {
        *field = 7;
    }
    handle_key(key(KeyCode::Right), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. }) if spec.isolated_profile == Some(None)
    ));

    // Other engines have no field 7 and never send the setting.
    let claude_idx = state
        .bots
        .iter()
        .position(|b| b.engine == EngineKind::ClaudeCode)
        .unwrap();
    state.selected_bot_idx = claude_idx;
    assert!(state.open_edit_bot_modal());
    for _ in 0..7 {
        handle_key(key(KeyCode::Tab), &mut state, None).await;
    }
    assert!(matches!(state.modal, Modal::EditBot { field: 0, .. }));
    assert_eq!(
        state
            .build_update_bot_spec()
            .map(|(_, s)| s.isolated_profile),
        Some(None)
    );
}

#[tokio::test]
async fn onboarding_refuses_an_engine_that_is_not_installed() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    for e in &mut state.engines {
        if e.engine == hespa_proto::EngineKind::ClaudeCode {
            e.available = false;
            e.logged_in = false;
        }
    }
    state.open_onboarding();
    if let Modal::Onboarding {
        step, engine_idx, ..
    } = &mut state.modal
    {
        *step = 1;
        *engine_idx = 0; // Claude Code
    }
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(matches!(state.modal, Modal::Onboarding { step: 1, .. }));
    assert!(!state.bots.iter().any(|b| b.name == "main"));
    let banner = state.status_banner.clone().unwrap_or_default();
    assert!(banner.contains("not installed"), "{banner}");
    assert!(banner.contains("claude.ai/install.sh"), "{banner}");
}

#[tokio::test]
async fn onboarding_defaults_to_a_ready_engine() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    for e in &mut state.engines {
        if e.engine == hespa_proto::EngineKind::ClaudeCode {
            e.available = false;
        }
    }
    state.open_onboarding();
    let choices = state.onboarding_engine_choices();
    let Modal::Onboarding { engine_idx, .. } = &state.modal else {
        panic!("onboarding");
    };
    assert_eq!(
        choices.get(*engine_idx),
        Some(&crate::app::OnboardingEngine::Cli(
            hespa_proto::EngineKind::Codex
        ))
    );
}

#[tokio::test]
async fn onboarding_endpoint_choice_continues_in_the_endpoint_form() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.open_onboarding();
    let endpoint_idx = state
        .onboarding_engine_choices()
        .iter()
        .position(|c| *c == crate::app::OnboardingEngine::Endpoint)
        .unwrap_or_default();
    if let Modal::Onboarding {
        step,
        engine_idx,
        perm_idx,
        ..
    } = &mut state.modal
    {
        *step = 1;
        *engine_idx = endpoint_idx;
        *perm_idx = 1; // manual
    }
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    let Modal::EndpointBot(form) = &state.modal else {
        panic!("expected the endpoint form, got {:?}", state.modal);
    };
    assert!(form.onboarding);
    assert_eq!(form.name, "main");
    assert_eq!(
        crate::app::PERMISSION_CHOICES.get(form.perm_idx),
        Some(&hespa_proto::PermissionMode::Manual)
    );
}

#[tokio::test]
async fn new_bot_refuses_an_engine_that_is_not_installed() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    for e in &mut state.engines {
        if e.engine == hespa_proto::EngineKind::Codex {
            e.available = false;
        }
    }
    state.open_create_bot_modal();
    let codex_idx = state
        .visible_engine_choices(None)
        .iter()
        .position(|k| *k == hespa_proto::EngineKind::Codex)
        .unwrap_or_default();
    if let Modal::CreateBot {
        name, engine_idx, ..
    } = &mut state.modal
    {
        "coder".clone_into(name);
        *engine_idx = codex_idx;
    }
    let before = state.bots.len();
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.bots.len(), before);
    assert!(matches!(state.modal, Modal::CreateBot { .. }));
    let banner = state.status_banner.clone().unwrap_or_default();
    assert!(banner.contains("npm install -g @openai/codex"), "{banner}");
}
