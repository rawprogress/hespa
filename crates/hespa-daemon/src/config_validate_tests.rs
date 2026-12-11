use super::*;

fn unknown(issues: &[ConfigIssue]) -> Vec<(&str, Option<u32>, Option<&str>)> {
    issues
        .iter()
        .filter(|i| i.kind == ConfigIssueKind::UnknownKey)
        .map(|i| (i.key.as_str(), i.line, i.suggestion.as_deref()))
        .collect()
}

#[test]
fn unknown_keys_are_located_and_get_a_suggestion() {
    let raw = "theme = \"neutral\"\nthme = \"dark\"\n\n[telegram]\nbot_token_env = \"TG\"\ndefault_bot = \"main\"\nallowed_user_id = [1]\n\n[autopilot]\nmax_restart_resume = 5\n";
    let checked = check_config_toml("config.toml", raw).unwrap();
    assert_eq!(checked.value.theme, "neutral");
    assert_eq!(
        unknown(&checked.issues),
        vec![
            ("thme", Some(2), Some("theme")),
            (
                "telegram.allowed_user_id",
                Some(7),
                Some("telegram.allowed_user_ids")
            ),
            (
                "autopilot.max_restart_resume",
                Some(10),
                Some("autopilot.max_restart_resumes")
            ),
        ]
    );
    let first = &checked.issues[0];
    assert_eq!(first.column, Some(1));
    assert_eq!(
        first.display_line(),
        "config.toml:2:1: unknown key `thme` is ignored (did you mean `theme`?)"
    );
}

#[test]
fn retention_and_log_section_keys_are_known() {
    let raw = "[retention]\nenabled = false\narchived_history_days = 30\nread_inbox_days = 0\nfinished_queue_days = 7\naudit_days = 365\nmedia_days = 60\nvacuum = true\naudit_dayz = 1\n\n[log]\nformat = \"json\"\nmax_size_mb = 20\nkeep = 3\n";
    let checked = check_config_toml("config.toml", raw).unwrap();
    assert!(!checked.value.retention.enabled);
    assert_eq!(checked.value.retention.archived_history_days, 30);
    assert_eq!(checked.value.retention.read_inbox_days, 0);
    assert_eq!(checked.value.log.format, hespa_proto::LogFormat::Json);
    assert_eq!(checked.value.log.keep, 3);
    assert_eq!(
        unknown(&checked.issues),
        vec![(
            "retention.audit_dayz",
            Some(9),
            Some("retention.audit_days")
        )]
    );
}

#[test]
fn memory_section_keys_are_known() {
    let raw = "[memory]\nstale_after_days = 30\nstale_after_dayz = 1\n\n[memory.embeddings]\nenabled = true\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"nomic-embed-text\"\napi_key_env = \"EMBED_KEY\"\ntimeout_secs = 5\nbatch_size = 8\nbatch_sise = 4\n";
    let checked = check_config_toml("config.toml", raw).unwrap();
    assert_eq!(checked.value.memory.stale_after_days, 30);
    assert!(checked.value.memory.embeddings.is_active());
    assert_eq!(checked.value.memory.embeddings.batch_size, 8);
    assert_eq!(
        unknown(&checked.issues),
        vec![
            (
                "memory.stale_after_dayz",
                Some(3),
                Some("memory.stale_after_days")
            ),
            (
                "memory.embeddings.batch_sise",
                Some(12),
                Some("memory.embeddings.batch_size")
            ),
        ]
    );
}

#[test]
fn aliases_for_renamed_keys_are_not_reported() {
    let raw = "[engines]\nenv_passthrough = [\"GH_TOKEN\"]\n";
    let checked = check_config_toml("config.toml", raw).unwrap();
    assert!(checked.issues.is_empty(), "{:?}", checked.issues);
    assert_eq!(checked.value.engine.env_passthrough, vec!["GH_TOKEN"]);
}

#[test]
fn far_off_keys_get_no_suggestion_and_map_keys_are_free() {
    let raw = "completely_unrelated_option = 1\n\n[autopilot.bots.coder]\nturn_stall_minutes = 5\n";
    let checked = check_config_toml("config.toml", raw).unwrap();
    assert_eq!(
        unknown(&checked.issues),
        vec![("completely_unrelated_option", Some(1), None)]
    );
}

#[test]
fn nested_map_values_and_dotted_keys_are_checked() {
    let raw = "autopilot.bots.coder.turn_stall_minute = 5\n";
    let checked = check_config_toml("config.toml", raw).unwrap();
    assert_eq!(
        unknown(&checked.issues),
        vec![(
            "autopilot.bots.coder.turn_stall_minute",
            Some(1),
            Some("autopilot.bots.coder.turn_stall_minutes")
        )]
    );
}

#[test]
fn invalid_toml_and_wrong_types_are_errors_with_a_location() {
    let err = check_config_toml(
        "config.toml",
        "theme = \"a\"\nquota_throttle_pct = \"high\"\n",
    )
    .unwrap_err();
    assert_eq!(err.kind, ConfigIssueKind::Invalid);
    assert_eq!(err.line, Some(2));
    let err = check_config_toml("config.toml", "[telegram\n").unwrap_err();
    assert_eq!(err.kind, ConfigIssueKind::Invalid);
    assert_eq!(err.line, Some(1));
}

#[test]
fn a_newer_config_version_is_reported() {
    let raw = format!("config_version = {}\n", CONFIG_VERSION + 1);
    let checked = check_config_toml("config.toml", &raw).unwrap();
    assert_eq!(checked.issues.len(), 1);
    assert_eq!(checked.issues[0].kind, ConfigIssueKind::NewerVersion);
    assert_eq!(checked.issues[0].line, Some(1));
    let current = check_config_toml("config.toml", "").unwrap();
    assert_eq!(current.value.config_version, CONFIG_VERSION);
    assert!(current.issues.is_empty());
}

#[test]
fn repo_manifest_unknown_keys_including_array_of_tables() {
    let raw = "worktree_setup = [\"make\"]\nship_draf = true\n\n[[gates]]\ncmd = \"cargo test\"\nstag = \"final\"\n";
    let checked = check_repo_manifest(".hespa.toml", raw).unwrap();
    assert_eq!(checked.value.worktree_setup, vec!["make"]);
    assert_eq!(
        unknown(&checked.issues),
        vec![
            ("ship_draf", Some(2), Some("ship_draft")),
            ("gates[0].stag", Some(6), Some("gates[0].stage")),
        ]
    );
}

#[test]
fn committed_json_schemas_are_up_to_date() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    for (file, fresh) in [
        ("config.schema.json", config_schema_json()),
        ("hespa-toml.schema.json", repo_manifest_schema_json()),
    ] {
        let committed = std::fs::read_to_string(docs.join(file)).unwrap_or_default();
        assert!(
            committed == fresh,
            "docs/{file} is stale: regenerate it with `cargo run -p hespa-cli -- config schema{} > docs/{file}`",
            if file.starts_with("hespa-toml") {
                " --repo"
            } else {
                ""
            }
        );
    }
}

#[test]
fn schema_lists_config_version_and_sections() {
    let schema: Value = serde_json::from_str(&config_schema_json()).unwrap();
    let props = schema.get("properties").unwrap();
    for key in [
        "config_version",
        "telegram",
        "matrix",
        "signal",
        "email",
        "autopilot",
        "engine",
        "remote",
    ] {
        assert!(props.get(key).is_some(), "schema lacks {key}");
    }
}

#[test]
fn unreadable_stored_settings_fall_back_and_are_recorded() {
    let value: Vec<String> = parse_stored_or_default("bot:test-unreadable", "permissions", "{nope");
    assert!(value.is_empty());
    let issues = current_issues();
    let issue = issues
        .iter()
        .find(|i| i.file == "bot:test-unreadable")
        .unwrap();
    assert_eq!(issue.kind, ConfigIssueKind::Unreadable);
    assert_eq!(issue.key, "permissions");
    record_issues("bot:test-unreadable", Vec::new());
    assert!(
        !current_issues()
            .iter()
            .any(|i| i.file == "bot:test-unreadable")
    );
}

#[test]
fn removed_themes_get_a_one_line_warning() {
    for (raw, warned) in [
        ("theme = \"forest\"\n", true),
        ("theme = \"Sand\"\n", true),
        ("theme = \"neutral\"\n", false),
        ("theme = \"light\"\n", false),
        ("theme = \"/themes/forest.toml\"\n", false),
    ] {
        let checked = check_config_toml("config.toml", raw).unwrap();
        let warnings = deprecation_warnings(&checked.value);
        assert_eq!(
            warnings.iter().any(|w| w.contains("was removed")),
            warned,
            "{raw}: {warnings:?}"
        );
        assert!(warnings.iter().all(|w| !w.contains('\n')));
    }
}
