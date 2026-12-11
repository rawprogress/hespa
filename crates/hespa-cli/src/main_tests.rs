use uuid::Uuid;

use super::*;

#[test]
fn parses_update_flags() -> Result<()> {
    let cli = Cli::try_parse_from(["hespa", "update", "--check"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Update {
            check: true,
            rollback: false,
            yes: false
        })
    ));
    let cli = Cli::try_parse_from(["hespa", "--json", "update", "--rollback", "-y"])?;
    assert!(cli.json);
    assert!(matches!(
        cli.command,
        Some(Commands::Update {
            check: false,
            rollback: true,
            yes: true
        })
    ));
    assert!(Cli::try_parse_from(["hespa", "update", "--check", "--rollback"]).is_err());
    assert!(is_readonly_command(&Cli::try_parse_from([
        "hespa", "update"
    ])?));
    Ok(())
}

#[test]
fn parses_send_steer_flag() -> Result<()> {
    let cli = Cli::try_parse_from(["hespa", "send", "coder", "also this", "--steer"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Send { steer: true, .. })
    ));
    let cli = Cli::try_parse_from(["hespa", "send", "coder", "hi"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Send { steer: false, .. })
    ));
    Ok(())
}

#[test]
fn parses_needs_and_ps_subcommands() -> Result<()> {
    let cli = Cli::try_parse_from(["hespa", "needs", "--json"])?;
    assert!(cli.json);
    assert!(matches!(
        cli.command,
        Some(Commands::Needs {
            local: false,
            action: None
        })
    ));
    let cli = Cli::try_parse_from(["hespa", "needs", "--local"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Needs { local: true, .. })
    ));
    let cli = Cli::try_parse_from([
        "hespa",
        "needs",
        "deny",
        "perm:1a2b",
        "--reason",
        "no",
        "--host",
        "laptop",
        "--local",
    ])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Needs {
            local: true,
            action: Some(NeedsAction::Deny { ref target, ref reason })
        }) if target.id == "perm:1a2b"
            && target.host.as_deref() == Some("laptop")
            && reason.as_deref() == Some("no")
    ));
    let cli = Cli::try_parse_from(["hespa", "needs", "reply", "kanban:9f8e", "ship", "it"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Needs {
            action: Some(NeedsAction::Reply { ref target, ref message }),
            ..
        }) if target.id == "kanban:9f8e" && message.join(" ") == "ship it"
    ));
    let cli = Cli::try_parse_from(["hespa", "needs", "answer", "perm:1a", "2", "3=yes"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Needs {
            action: Some(NeedsAction::Answer { ref answers, .. }),
            ..
        }) if answers == &["2".to_owned(), "3=yes".to_owned()]
    ));
    let cli = Cli::try_parse_from(["hespa", "needs", "approve", "plan1", "--auto-accept"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Needs {
            action: Some(NeedsAction::Approve {
                auto_accept: true,
                ..
            }),
            ..
        })
    ));
    assert!(Cli::try_parse_from(["hespa", "needs", "reply", "kanban:9f8e"]).is_err());

    let cli = Cli::try_parse_from(["hespa", "ps", "--json"])?;
    assert!(cli.json);
    assert!(matches!(cli.command, Some(Commands::Ps { action: None })));
    let cli = Cli::try_parse_from(["hespa", "ps", "stop", "aaaa1111"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Ps {
            action: Some(PsAction::Stop { ref session })
        }) if session == "aaaa1111"
    ));
    Ok(())
}

#[test]
fn parses_daemon_start_with_bind_and_pin() -> Result<()> {
    let cli = Cli::try_parse_from([
        "hespa",
        "--data-dir",
        "/tmp/hespa-test",
        "daemon",
        "--bind",
        "127.0.0.1:17440",
        "--pin-claude",
        "2.1.336",
        "start",
    ])?;
    assert_eq!(cli.data_dir, Some(PathBuf::from("/tmp/hespa-test")));
    match cli.command {
        Some(Commands::Daemon {
            bind,
            pin_claude,
            action,
            replay,
            demo,
        }) => {
            assert_eq!(bind, Some("127.0.0.1:17440".parse()?));
            assert_eq!(pin_claude.as_deref(), Some("2.1.336"));
            assert!(matches!(action, Some(DaemonAction::Start)));
            assert!(replay.is_none() && !demo);
        }
        other => anyhow::bail!("expected Daemon command, got {other:?}"),
    }
    Ok(())
}

#[test]
fn parses_daemon_replay_and_demo_flags() -> Result<()> {
    let cli = Cli::try_parse_from([
        "hespa",
        "daemon",
        "run",
        "--replay",
        "builtin:e2e",
        "--bind",
        "127.0.0.1:17690",
    ])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Daemon { ref replay, demo: false, bind: Some(_), action: Some(DaemonAction::Run), .. })
            if replay.as_deref() == Some("builtin:e2e")
    ));
    let demo = Cli::try_parse_from(["hespa", "daemon", "--demo"])?;
    assert!(matches!(
        demo.command,
        Some(Commands::Daemon {
            demo: true,
            action: None,
            ..
        })
    ));
    Ok(())
}

#[test]
fn parses_bot_create_with_effort_and_engine() -> Result<()> {
    let cli = Cli::try_parse_from([
        "hespa",
        "bot",
        "create",
        "coder",
        "--engine",
        "claude",
        "--effort",
        "high",
        "--permissions",
        "accept-edits",
    ])?;
    match cli.command {
        Some(Commands::Bot {
            action: BotAction::Create { name, effort, .. },
            ..
        }) => {
            assert_eq!(name, "coder");
            assert_eq!(effort, "high");
        }
        other => anyhow::bail!("expected Bot Create, got {other:?}"),
    }
    Ok(())
}

#[test]
fn parses_memory_and_room_and_audit_subcommands() -> Result<()> {
    let mem = Cli::try_parse_from(["hespa", "memory", "recall", "deployment", "--limit", "5"])?;
    assert!(matches!(
        mem.command,
        Some(Commands::Memory {
            action: MemoryAction::Recall { limit: 5, .. },
            ..
        })
    ));

    let forget = Cli::try_parse_from([
        "hespa",
        "memory",
        "forget",
        "00000000-0000-0000-0000-000000000001",
        "--hard",
        "--yes",
    ])?;
    assert!(matches!(
        forget.command,
        Some(Commands::Memory {
            action: MemoryAction::Forget {
                hard: true,
                yes: true,
                ..
            },
            ..
        })
    ));
    let export = Cli::try_parse_from([
        "hespa", "memory", "export", "--format", "md", "--all", "-o", "mem.md",
    ])?;
    assert!(matches!(
        export.command,
        Some(Commands::Memory {
            action: MemoryAction::Export {
                format: commands::CliMemoryExportFormat::Markdown,
                all: true,
                output: Some(_),
                ..
            },
            ..
        })
    ));
    for sub in ["review", "compact"] {
        assert!(Cli::try_parse_from(["hespa", "memory", sub]).is_ok());
    }
    let job = Cli::try_parse_from([
        "hespa",
        "job",
        "create",
        "--bot",
        "bot",
        "--name",
        "weekly-memory-review",
        "--kind",
        "cron",
        "--spec",
        "0 9 * * 1",
        "--action",
        "memory-review",
    ]);
    assert!(job.is_ok(), "{job:?}");

    let room = Cli::try_parse_from(["hespa", "room", "create", "ops", "--bots", "a,b"])?;
    assert!(matches!(
        room.command,
        Some(Commands::Room {
            action: RoomAction::Create { .. },
            ..
        })
    ));

    let audit = Cli::try_parse_from([
        "hespa",
        "audit",
        "--kind",
        "memory_remember",
        "--limit",
        "10",
    ])?;
    assert!(matches!(
        audit.command,
        Some(Commands::Audit { limit: 10, .. })
    ));
    Ok(())
}

#[test]
fn parses_kanban_subcommands() -> Result<()> {
    let id = Uuid::new_v4();
    let parent = Uuid::new_v4();
    let id_str = id.to_string();
    let parent_str = parent.to_string();

    let list = Cli::try_parse_from(["hespa", "kanban", "list", "--board", "release"])?;
    assert!(matches!(
        list.command,
        Some(Commands::Kanban {
            action: KanbanAction::List { board: Some(_) },
            ..
        })
    ));

    let show = Cli::try_parse_from(["hespa", "kanban", "show", &id_str])?;
    assert!(matches!(
        show.command,
        Some(Commands::Kanban {
            action: KanbanAction::Show { task_id },
            ..
        }) if task_id == id
    ));

    let create = Cli::try_parse_from([
        "hespa",
        "kanban",
        "create",
        "Ship v0.4",
        "--body",
        "Run full suite",
        "--bot",
        "coder",
        "--worktree",
        "--parent",
        &parent_str,
        "--goal",
        "--gate",
        "cargo test",
        "--board",
        "release",
    ])?;
    match create.command {
        Some(Commands::Kanban {
            action:
                KanbanAction::Create {
                    title,
                    worktree,
                    parents,
                    goal,
                    gate,
                    board,
                    ..
                },
            ..
        }) => {
            assert_eq!(title, "Ship v0.4");
            assert!(worktree);
            assert_eq!(parents, vec![parent]);
            assert!(goal);
            assert_eq!(gate.as_deref(), Some("cargo test"));
            assert_eq!(board.as_deref(), Some("release"));
        }
        other => anyhow::bail!("expected Kanban Create, got {other:?}"),
    }

    let mv = Cli::try_parse_from([
        "hespa",
        "kanban",
        "move",
        &id_str,
        "review",
        "--comment",
        "Ready for QA",
    ])?;
    assert!(matches!(
        mv.command,
        Some(Commands::Kanban {
            action: KanbanAction::Move {
                status: crate::commands_v04::CliKanbanStatus::Review,
                comment: Some(_),
                ..
            },
            ..
        })
    ));

    let comment = Cli::try_parse_from(["hespa", "kanban", "comment", &id_str, "Looks good"])?;
    assert!(matches!(
        comment.command,
        Some(Commands::Kanban {
            action: KanbanAction::Comment { .. },
            ..
        })
    ));

    let reply = Cli::try_parse_from(["hespa", "kanban", "reply", &id_str, "Use option A"])?;
    assert!(matches!(
        reply.command,
        Some(Commands::Kanban {
            action: KanbanAction::Reply {
                task_id,
                ref message,
                no_resume: false,
            },
            ..
        }) if task_id == id && message == "Use option A"
    ));

    let reply_no_resume = Cli::try_parse_from([
        "hespa",
        "kanban",
        "reply",
        &id_str,
        "Hold for now",
        "--no-resume",
    ])?;
    assert!(matches!(
        reply_no_resume.command,
        Some(Commands::Kanban {
            action: KanbanAction::Reply {
                task_id,
                ref message,
                no_resume: true,
            },
            ..
        }) if task_id == id && message == "Hold for now"
    ));

    let dispatch = Cli::try_parse_from(["hespa", "kanban", "dispatch", "--board", "default"])?;
    assert!(matches!(
        dispatch.command,
        Some(Commands::Kanban {
            action: KanbanAction::Dispatch { board: Some(_) },
            ..
        })
    ));

    let del = Cli::try_parse_from(["hespa", "kanban", "delete", &id_str])?;
    assert!(matches!(
        del.command,
        Some(Commands::Kanban {
            action: KanbanAction::Delete { task_id },
            ..
        }) if task_id == id
    ));
    Ok(())
}

#[test]
fn parses_hook_subcommands() -> Result<()> {
    let list = Cli::try_parse_from(["hespa", "hook", "list"])?;
    assert!(matches!(
        list.command,
        Some(Commands::Hook {
            action: HookActionCmd::List,
            ..
        })
    ));

    let shell = Cli::try_parse_from([
        "hespa",
        "hook",
        "add-shell",
        "guard",
        "--events",
        "tool_pre,turn_end",
        "--cmd",
        "./scripts/guard.sh",
        "--timeout",
        "10",
        "--fail-open",
    ])?;
    assert!(matches!(
        shell.command,
        Some(Commands::Hook {
            action: HookActionCmd::AddShell {
                timeout: 10,
                fail_open: true,
                ..
            },
            ..
        })
    ));

    let webhook = Cli::try_parse_from([
        "hespa",
        "hook",
        "add-webhook",
        "slack-notify",
        "--events",
        "goal_achieved,kanban_done",
        "--webhook-url",
        "https://example.test/hook",
        "--secret-env",
        "HESPA_HOOK_SECRET",
        "--timeout",
        "20",
    ])?;
    assert!(matches!(
        webhook.command,
        Some(Commands::Hook {
            action: HookActionCmd::AddWebhook {
                ref url,
                secret_env: Some(_),
                timeout: 20,
                ..
            },
            ..
        }) if url == "https://example.test/hook"
    ));
    // The webhook URL must not leak into the global daemon `--url` option.
    assert!(webhook.url.is_none());

    let toggle = Cli::try_parse_from(["hespa", "hook", "toggle", "hook-1", "--enabled", "false"])?;
    assert!(matches!(
        toggle.command,
        Some(Commands::Hook {
            action: HookActionCmd::Toggle { enabled: false, .. },
            ..
        })
    ));

    let test = Cli::try_parse_from(["hespa", "hook", "test", "hook-1"])?;
    assert!(matches!(
        test.command,
        Some(Commands::Hook {
            action: HookActionCmd::Test { .. },
            ..
        })
    ));

    let del = Cli::try_parse_from(["hespa", "hook", "delete", "hook-1"])?;
    assert!(matches!(
        del.command,
        Some(Commands::Hook {
            action: HookActionCmd::Delete { .. },
            ..
        })
    ));
    Ok(())
}

#[test]
fn parses_goal_and_loop_subcommands() -> Result<()> {
    let sid = Uuid::new_v4();
    let sid_str = sid.to_string();

    let gset = Cli::try_parse_from([
        "hespa",
        "goal",
        "set",
        &sid_str,
        "Make all tests pass",
        "--verify",
        "cargo test --workspace",
        "--gate",
        "cargo clippy --workspace",
        "--gate",
        "cargo test",
        "--max-turns",
        "12",
    ])?;
    match gset.command {
        Some(Commands::Goal {
            action:
                GoalActionCmd::Set {
                    session,
                    gates,
                    max_turns,
                    verify,
                    ..
                },
            ..
        }) => {
            assert_eq!(session, sid.to_string());
            assert_eq!(gates.len(), 2);
            assert_eq!(max_turns, 12);
            assert_eq!(verify.as_deref(), Some("cargo test --workspace"));
        }
        other => anyhow::bail!("expected Goal Set, got {other:?}"),
    }

    for sub in ["status", "pause", "resume", "clear"] {
        let parsed = Cli::try_parse_from(["hespa", "goal", sub, &sid_str])?;
        assert!(matches!(parsed.command, Some(Commands::Goal { .. })));
    }

    let gadd = Cli::try_parse_from(["hespa", "goal", "gate-add", &sid_str, "cargo fmt --check"])?;
    assert!(matches!(
        gadd.command,
        Some(Commands::Goal {
            action: GoalActionCmd::GateAdd { .. },
            ..
        })
    ));

    let lset = Cli::try_parse_from([
        "hespa",
        "loop",
        "set",
        &sid_str,
        "Check CI status",
        "--every",
        "120",
        "--times",
        "10",
    ])?;
    assert!(matches!(
        lset.command,
        Some(Commands::Loop {
            action: LoopActionCmd::Set {
                every: Some(120),
                times: Some(10),
                forever: false,
                ..
            },
            ..
        })
    ));

    let lforever = Cli::try_parse_from([
        "hespa",
        "loop",
        "set",
        &sid_str,
        "Monitor logs",
        "--forever",
    ])?;
    assert!(matches!(
        lforever.command,
        Some(Commands::Loop {
            action: LoopActionCmd::Set {
                every: None,
                forever: true,
                ..
            },
            ..
        })
    ));

    for sub in ["status", "pause", "resume", "stop"] {
        let parsed = Cli::try_parse_from(["hespa", "loop", sub, &sid_str])?;
        assert!(matches!(parsed.command, Some(Commands::Loop { .. })));
    }
    Ok(())
}

#[test]
fn parses_export_btw_and_handoff_subcommands() -> Result<()> {
    let sid = Uuid::new_v4();
    let sid_str = sid.to_string();

    let exp = Cli::try_parse_from([
        "hespa",
        "export",
        &sid_str,
        "--format",
        "html",
        "--out",
        "/tmp/out.html",
        "--no-redact",
    ])?;
    assert!(matches!(
        exp.command,
        Some(Commands::Export {
            ref session,
            format: CliExportFormat::Html,
            out: Some(_),
            no_redact: true,
            ..
        }) if *session == sid_str
    ));

    let btw = Cli::try_parse_from(["hespa", "btw", &sid_str, "Which file defines Store?"])?;
    assert!(matches!(
        btw.command,
        Some(Commands::Btw { ref session, .. }) if *session == sid_str
    ));

    let handoff = Cli::try_parse_from([
        "hespa",
        "handoff",
        &sid_str,
        "telegram",
        "--chat-id",
        "123456",
    ])?;
    assert!(matches!(
        handoff.command,
        Some(Commands::Handoff {
            ref session,
            target: CliHandoffTarget::Telegram,
            chat_id: Some(_),
            ..
        }) if *session == sid_str
    ));

    let send = Cli::try_parse_from([
        "hespa",
        "send",
        "coder",
        "Analyze these",
        "--image",
        "shot.png",
        "--attach",
        "report.pdf",
    ])?;
    assert!(matches!(
        send.command,
        Some(Commands::Send { images, .. }) if images.len() == 2
    ));
    Ok(())
}

#[test]
fn parses_epic_plan_subcommands() -> Result<()> {
    let plans = Cli::try_parse_from(["hespa", "epic", "plans"])?;
    assert!(matches!(
        plans.command,
        Some(Commands::Epic {
            action: Some(EpicAction::Plans),
            ..
        })
    ));
    let approve = Cli::try_parse_from(["hespa", "epic", "approve", "auth"])?;
    assert!(matches!(
        approve.command,
        Some(Commands::Epic { action: Some(EpicAction::Approve { ref board }), .. }) if board == "auth"
    ));
    let reject =
        Cli::try_parse_from(["hespa", "epic", "reject", "auth", "--feedback", "split it"])?;
    assert!(matches!(
        reject.command,
        Some(Commands::Epic {
            action: Some(EpicAction::Reject { ref board, feedback: Some(ref f) }),
            ..
        }) if board == "auth" && f == "split it"
    ));
    let auto = Cli::try_parse_from([
        "hespa",
        "epic",
        "--bot",
        "architect",
        "--auto-approve",
        "Overnight epic",
    ])?;
    assert!(matches!(
        auto.command,
        Some(Commands::Epic {
            action: None,
            plan: EpicPlanArgs {
                auto_approve: true,
                ..
            },
        })
    ));
    let settings = Cli::try_parse_from([
        "hespa",
        "epic",
        "settings",
        "auth",
        "--auto-approve-plan",
        "on",
        "--max-conflict-rounds",
        "3",
        "--gate-integrity",
        "fail",
    ])?;
    match settings.command {
        Some(Commands::Epic {
            action: Some(EpicAction::Settings { patch, .. }),
            ..
        }) => {
            let mut s = hespa_proto::KanbanBoardSettings::default();
            patch.apply(&mut s);
            assert_eq!(s.auto_approve_plan, Some(true));
            assert_eq!(s.max_conflict_rounds, Some(3));
            assert_eq!(
                s.gate_integrity,
                Some(hespa_proto::KanbanGateIntegrityMode::Fail)
            );
        }
        other => anyhow::bail!("expected epic settings, got {other:?}"),
    }
    Ok(())
}

#[test]
fn parses_epic_ship_flags_and_subcommands() -> Result<()> {
    use crate::commands_v04::{CliShipMode, SettingPatch};
    use hespa_proto::KanbanShipMode;

    let plan = Cli::try_parse_from([
        "hespa",
        "epic",
        "--bot",
        "architect",
        "Add OAuth2 login flow",
        "--ship",
        "pr",
        "--auto-merge",
        "false",
    ])?;
    assert!(matches!(
        plan.command,
        Some(Commands::Epic {
            action: None,
            plan: EpicPlanArgs {
                bot: Some(ref bot),
                spec: Some(ref spec),
                ship: Some(CliShipMode::Pr),
                auto_merge: Some(false),
                ..
            },
        }) if bot == "architect" && spec == "Add OAuth2 login flow"
    ));

    // The planner form still needs both `--bot` and a spec.
    assert!(Cli::try_parse_from(["hespa", "epic", "Add OAuth2 login flow"]).is_err());
    assert!(Cli::try_parse_from(["hespa", "epic", "--bot", "architect"]).is_err());
    assert!(Cli::try_parse_from(["hespa", "epic", "--bot", "a", "spec", "--ship", "x"]).is_err());

    let report_all = Cli::try_parse_from(["hespa", "epic", "report", "--json"])?;
    assert!(report_all.json);
    assert!(matches!(
        report_all.command,
        Some(Commands::Epic {
            action: Some(EpicAction::Report { board: None }),
            ..
        })
    ));

    let report = Cli::try_parse_from(["hespa", "epic", "report", "auth"])?;
    assert!(matches!(
        report.command,
        Some(Commands::Epic {
            action: Some(EpicAction::Report { board: Some(ref b) }),
            ..
        }) if b == "auth"
    ));

    let show = Cli::try_parse_from(["hespa", "epic", "settings", "auth"])?;
    match show.command {
        Some(Commands::Epic {
            action: Some(EpicAction::Settings { board, patch }),
            ..
        }) => {
            assert_eq!(board, "auth");
            assert!(patch.is_empty());
        }
        other => anyhow::bail!("expected epic settings, got {other:?}"),
    }

    let set = Cli::try_parse_from([
        "hespa",
        "epic",
        "settings",
        "auth",
        "--ship",
        "pr",
        "--auto-merge",
        "inherit",
        "--draft",
        "on",
        "--labels",
        "autopilot,nightly",
        "--max-review-rounds",
        "3",
        "--max-ci-fix-rounds",
        "inherit",
    ])?;
    match set.command {
        Some(Commands::Epic {
            action: Some(EpicAction::Settings { board, patch }),
            ..
        }) => {
            assert_eq!(board, "auth");
            assert_eq!(patch.ship, Some(SettingPatch::Set(KanbanShipMode::Pr)));
            assert_eq!(patch.auto_merge, Some(SettingPatch::Inherit));
            assert_eq!(patch.draft, Some(SettingPatch::Set(true)));
            assert_eq!(
                patch.labels,
                Some(SettingPatch::Set(vec![
                    "autopilot".to_owned(),
                    "nightly".to_owned()
                ]))
            );
            assert_eq!(patch.max_review_rounds, Some(SettingPatch::Set(3)));
            assert_eq!(patch.max_ci_fix_rounds, Some(SettingPatch::Inherit));
        }
        other => anyhow::bail!("expected epic settings, got {other:?}"),
    }
    assert!(
        Cli::try_parse_from(["hespa", "epic", "settings", "auth", "--draft", "maybe"]).is_err()
    );
    Ok(())
}

#[test]
fn parses_kanban_ship_pipeline_subcommands() -> Result<()> {
    let id = Uuid::new_v4();
    let id_str = id.to_string();

    let approve =
        Cli::try_parse_from(["hespa", "kanban", "approve", &id_str, "--summary", "LGTM"])?;
    assert!(matches!(
        approve.command,
        Some(Commands::Kanban {
            action: KanbanAction::Approve { task_id, summary: Some(ref s) },
        }) if task_id == id && s == "LGTM"
    ));

    let changes = Cli::try_parse_from([
        "hespa",
        "kanban",
        "changes",
        &id_str,
        "--finding",
        "Missing test",
        "--finding",
        "Unchecked error",
    ])?;
    assert!(matches!(
        changes.command,
        Some(Commands::Kanban {
            action: KanbanAction::Changes { task_id, ref findings, summary: None },
        }) if task_id == id && findings.len() == 2
    ));
    // `changes` needs at least one finding.
    assert!(Cli::try_parse_from(["hespa", "kanban", "changes", &id_str]).is_err());

    for (sub, check) in [("ship", 0_u8), ("recheck", 1), ("merge", 2)] {
        let parsed = Cli::try_parse_from(["hespa", "kanban", sub, &id_str])?;
        let ok = match (parsed.command, check) {
            (
                Some(Commands::Kanban {
                    action: KanbanAction::Ship { task_id },
                }),
                0,
            )
            | (
                Some(Commands::Kanban {
                    action: KanbanAction::Recheck { task_id },
                }),
                1,
            )
            | (
                Some(Commands::Kanban {
                    action: KanbanAction::Merge { task_id },
                }),
                2,
            ) => task_id == id,
            _ => false,
        };
        assert!(ok, "failed to parse `hespa kanban {sub}`");
    }

    let mv = Cli::try_parse_from(["hespa", "kanban", "move", &id_str, "awaiting-ci"])?;
    assert!(matches!(
        mv.command,
        Some(Commands::Kanban {
            action: KanbanAction::Move {
                status: crate::commands_v04::CliKanbanStatus::AwaitingCi,
                ..
            },
        })
    ));
    Ok(())
}

#[test]
fn parses_epic_and_kanban_reviewer_flags() -> Result<()> {
    let epic = Cli::try_parse_from([
        "hespa",
        "epic",
        "--bot",
        "architect",
        "--coder",
        "claude-dev",
        "--reviewer",
        "codex-rev",
        "--board",
        "v1",
        "Add OAuth2 login flow",
    ])?;
    assert!(matches!(
        epic.command,
        Some(Commands::Epic {
            action: None,
            plan: EpicPlanArgs {
                bot: Some(ref bot),
                coder: Some(ref coder),
                reviewer: Some(ref reviewer),
                board: Some(ref board),
                spec: Some(ref spec),
                ship: None,
                auto_merge: None,
                auto_approve: false,
            },
        }) if bot == "architect"
            && coder == "claude-dev"
            && reviewer == "codex-rev"
            && board == "v1"
            && spec == "Add OAuth2 login flow"
    ));

    let create = Cli::try_parse_from([
        "hespa",
        "kanban",
        "create",
        "Implement PKCE",
        "--bot",
        "claude-dev",
        "--reviewer",
        "codex-rev",
        "--worktree",
        "--goal",
    ])?;
    assert!(matches!(
        create.command,
        Some(Commands::Kanban {
            action: KanbanAction::Create {
                reviewer: Some(ref r),
                worktree: true,
                goal: true,
                ..
            },
            ..
        }) if r == "codex-rev"
    ));
    Ok(())
}

#[test]
fn parses_playbook_subcommands() -> Result<()> {
    let init = Cli::try_parse_from(["hespa", "playbook", "init", "rust"])?;
    assert!(matches!(
        init.command,
        Some(Commands::Playbook {
            action: PlaybookAction::Init { ref name },
            ..
        }) if name == "rust"
    ));

    let search = Cli::try_parse_from([
        "hespa",
        "playbook",
        "search",
        "rust",
        "async locks",
        "--context",
        "--limit",
        "5",
    ])?;
    assert!(matches!(
        search.command,
        Some(Commands::Playbook {
            action: PlaybookAction::Search {
                context: true,
                limit: 5,
                ..
            },
            ..
        })
    ));

    let ingest = Cli::try_parse_from([
        "hespa",
        "playbook",
        "ingest",
        "rust",
        "https://example.com/article",
        "--bot",
        "coder",
        "--lang",
        "en",
        "--text-only",
    ])?;
    assert!(matches!(
        ingest.command,
        Some(Commands::Playbook {
            action: PlaybookAction::Ingest {
                text_only: true,
                bot: Some(_),
                ..
            },
            ..
        })
    ));

    let q = Cli::try_parse_from([
        "hespa",
        "playbook",
        "queue",
        "add",
        "rust",
        "https://example.com/1",
        "./notes.pdf",
    ])?;
    assert!(matches!(
        q.command,
        Some(Commands::Playbook {
            action: PlaybookAction::Queue { .. },
            ..
        })
    ));

    let synth = Cli::try_parse_from([
        "hespa",
        "playbook",
        "synthesize",
        "rust",
        "--topic",
        "async",
    ])?;
    assert!(matches!(
        synth.command,
        Some(Commands::Playbook {
            action: PlaybookAction::Synthesize { topic: Some(_), .. },
            ..
        })
    ));

    let consult = Cli::try_parse_from([
        "hespa",
        "playbook",
        "consult",
        "rust",
        "How do I avoid mutex deadlocks?",
    ])?;
    assert!(matches!(
        consult.command,
        Some(Commands::Playbook {
            action: PlaybookAction::Consult { .. },
            ..
        })
    ));
    Ok(())
}

#[test]
fn parses_job_toggle_false_session_bot_update_inbox_and_global_flags() -> Result<()> {
    let jid = Uuid::new_v4();
    let jid_str = jid.to_string();

    // Job toggle with explicit `--enabled false` (was previously broken without ArgAction::Set).
    let toggle = Cli::try_parse_from(["hespa", "job", "toggle", &jid_str, "--enabled", "false"])?;
    assert!(matches!(
        toggle.command,
        Some(Commands::Job {
            action: JobAction::Toggle { ref id, enabled: false }
        }) if *id == jid_str
    ));

    // Session subcommands.
    let slist = Cli::try_parse_from(["hespa", "--json", "session", "list", "coder"])?;
    assert!(slist.json);
    assert!(matches!(
        slist.command,
        Some(Commands::Session {
            action: SessionAction::List { ref bot }
        }) if bot == "coder"
    ));

    let screate = Cli::try_parse_from([
        "hespa",
        "session",
        "create",
        "coder",
        "Fix auth",
        "--worktree",
    ])?;
    assert!(matches!(
        screate.command,
        Some(Commands::Session {
            action: SessionAction::Create {
                ref bot,
                ref title,
                worktree: true
            }
        }) if bot == "coder" && title == "Fix auth"
    ));

    let sid = Uuid::new_v4();
    let sid_str = sid.to_string();
    let sfork = Cli::try_parse_from(["hespa", "session", "fork", &sid_str, "Branch B"])?;
    assert!(matches!(
        sfork.command,
        Some(Commands::Session {
            action: SessionAction::Fork { ref session, .. }
        }) if *session == sid_str
    ));

    let sint = Cli::try_parse_from(["hespa", "session", "interrupt", &sid_str])?;
    assert!(matches!(
        sint.command,
        Some(Commands::Session {
            action: SessionAction::Interrupt { ref session }
        }) if *session == sid_str
    ));

    // Bot update & bot create --base-url.
    let bupdate = Cli::try_parse_from([
        "hespa",
        "bot",
        "update",
        "coder",
        "--model",
        "sonnet",
        "--effort",
        "high",
        "--permissions",
        "manual",
        "--persona",
        "Rust reviewer",
    ])?;
    assert!(matches!(
        bupdate.command,
        Some(Commands::Bot {
            action: BotAction::Update {
                ref name,
                model: Some(ref m),
                effort: Some(ref e),
                permissions: Some(_),
                persona: Some(ref p),
                ..
            }
        }) if name == "coder" && m == "sonnet" && e == "high" && p == "Rust reviewer"
    ));

    let bcreate = Cli::try_parse_from([
        "hespa",
        "bot",
        "create",
        "local-llm",
        "--api-key-env",
        "OPENAI_API_KEY",
        "--base-url",
        "http://127.0.0.1:11434/v1",
    ])?;
    assert!(matches!(
        bcreate.command,
        Some(Commands::Bot {
            action: BotAction::Create {
                base_url: Some(ref u),
                api_key_env: Some(ref k),
                ..
            }
        }) if u == "http://127.0.0.1:11434/v1" && k == "OPENAI_API_KEY"
    ));

    // Inbox subcommands & bare `--unread`.
    let inbox_bare = Cli::try_parse_from(["hespa", "inbox", "--unread", "--json"])?;
    assert!(inbox_bare.json);
    assert!(matches!(
        inbox_bare.command,
        Some(Commands::Inbox {
            unread: true,
            action: None
        })
    ));
    let inbox_approve = Cli::try_parse_from(["hespa", "inbox", "approve", &sid_str])?;
    assert!(matches!(
        inbox_approve.command,
        Some(Commands::Inbox {
            action: Some(InboxAction::Approve { id }),
            ..
        }) if id == sid
    ));

    // Global `--url` works before AND after subcommand.
    let url_before = Cli::try_parse_from([
        "hespa",
        "--url",
        "ws://10.0.0.2:7420/ws",
        "bot",
        "list",
        "--json",
    ])?;
    assert_eq!(url_before.url.as_deref(), Some("ws://10.0.0.2:7420/ws"));
    assert!(url_before.json);

    let url_after =
        Cli::try_parse_from(["hespa", "bot", "--url", "ws://10.0.0.2:7420/ws", "list"])?;
    assert_eq!(url_after.url.as_deref(), Some("ws://10.0.0.2:7420/ws"));

    // Bare `hespa --demo --no-intro` and `hespa send --session <id> --auto-approve`.
    let bare_demo = Cli::try_parse_from(["hespa", "--demo", "--no-intro"])?;
    assert!(bare_demo.command.is_none());
    assert!(bare_demo.demo);
    assert!(bare_demo.no_intro);
    assert!(is_readonly_command(&bare_demo));

    let send_opts = Cli::try_parse_from([
        "hespa",
        "send",
        "coder",
        "Run tests",
        "--session",
        &sid_str,
        "--auto-approve",
    ])?;
    assert!(matches!(
        send_opts.command,
        Some(Commands::Send {
            session: Some(s),
            auto_approve: true,
            ..
        }) if s == sid_str
    ));
    Ok(())
}

#[test]
fn parses_v04_interop_and_parity_subcommands() -> Result<()> {
    let id = Uuid::new_v4();
    let id_str = id.to_string();

    let acp = Cli::try_parse_from(["hespa", "acp", "--bot", "coder"])?;
    assert!(matches!(
        acp.command,
        Some(Commands::Acp { bot: Some(ref b) }) if b == "coder"
    ));

    let onboard = Cli::try_parse_from(["hespa", "onboard"])?;
    assert!(matches!(
        onboard.command,
        Some(Commands::Onboard {
            yes: false,
            skip_install: false,
            no_launch: false,
            ref recipes,
            permissions: None,
        }) if recipes.is_empty()
    ));
    let with_mode = Cli::try_parse_from(["hespa", "onboard", "--permissions", "accept-edits"])?;
    assert!(matches!(
        with_mode.command,
        Some(Commands::Onboard {
            permissions: Some(crate::commands::CliPermissionMode::AcceptEdits),
            ..
        })
    ));

    let with_recipes = Cli::try_parse_from([
        "hespa",
        "onboard",
        "--yes",
        "--recipe",
        "morning-briefing",
        "--recipe",
        "ci-triage",
    ])?;
    assert!(matches!(
        with_recipes.command,
        Some(Commands::Onboard { ref recipes, .. })
            if recipes == &["morning-briefing".to_owned(), "ci-triage".to_owned()]
    ));

    let catalog = Cli::try_parse_from(["hespa", "library", "catalog"])?;
    assert!(matches!(
        catalog.command,
        Some(Commands::Library {
            action: LibraryAction::Catalog
        })
    ));
    let add_recipe = Cli::try_parse_from(["hespa", "library", "add", "github"])?;
    assert!(matches!(
        add_recipe.command,
        Some(Commands::Library {
            action: LibraryAction::Add { recipe: Some(ref r), kind: None, .. }
        }) if r == "github"
    ));
    let add_custom = Cli::try_parse_from([
        "hespa", "library", "add", "--kind", "mcp", "--name", "x", "--file", "x.json",
    ])?;
    assert!(matches!(
        add_custom.command,
        Some(Commands::Library {
            action: LibraryAction::Add {
                recipe: None,
                kind: Some(_),
                ..
            }
        })
    ));
    assert!(Cli::try_parse_from(["hespa", "library", "add", "github", "--name", "x"]).is_err());
    assert!(Cli::try_parse_from(["hespa", "library", "add", "--kind", "mcp"]).is_err());

    let recipes = Cli::try_parse_from(["hespa", "job", "recipes"])?;
    assert!(matches!(
        recipes.command,
        Some(Commands::Job {
            action: JobAction::Recipes
        })
    ));
    let from_recipe =
        Cli::try_parse_from(["hespa", "job", "from-recipe", "ci-triage", "--bot", "main"])?;
    assert!(matches!(
        from_recipe.command,
        Some(Commands::Job {
            action: JobAction::FromRecipe { ref recipe, ref bot }
        }) if recipe == "ci-triage" && bot == "main"
    ));

    let setup_alias =
        Cli::try_parse_from(["hespa", "setup", "--yes", "--skip-install", "--no-launch"])?;
    assert!(matches!(
        setup_alias.command,
        Some(Commands::Onboard {
            yes: true,
            skip_install: true,
            no_launch: true,
            ..
        })
    ));

    let bare_no_onboard = Cli::try_parse_from(["hespa", "--no-onboard"])?;
    assert!(bare_no_onboard.no_onboard);

    let channels = Cli::try_parse_from(["hespa", "channels", "--json"])?;
    assert!(channels.json);
    assert!(matches!(
        channels.command,
        Some(Commands::Channels { action: None })
    ));
    assert!(!is_readonly_command(&channels));

    let send = Cli::try_parse_from([
        "hespa",
        "channels",
        "send",
        "telegram:42",
        "build",
        "is",
        "green",
        "--file",
        "r.pdf",
    ])?;
    let Some(Commands::Channels {
        action: Some(channels_cmd::ChannelsAction::Send { target, text, file }),
    }) = send.command
    else {
        panic!("expected channels send");
    };
    assert_eq!(target, "telegram:42");
    assert_eq!(text.join(" "), "build is green");
    assert_eq!(file.as_deref(), Some(std::path::Path::new("r.pdf")));
    assert!(Cli::try_parse_from(["hespa", "channels", "send", "telegram"]).is_err());

    let pair_list = Cli::try_parse_from(["hespa", "pairing", "list"])?;
    assert!(matches!(
        pair_list.command,
        Some(Commands::Pairing {
            action: ops::PairingAction::List
        })
    ));

    let pair_approve = Cli::try_parse_from(["hespa", "pairing", "approve", "slack", "ABCD1234"])?;
    assert!(matches!(
        pair_approve.command,
        Some(Commands::Pairing {
            action: ops::PairingAction::Approve {
                ref first,
                second: Some(ref code),
            }
        }) if first == "slack" && code == "ABCD1234"
    ));

    let bak = Cli::try_parse_from(["hespa", "backup", "/tmp/hespa.tar.gz"])?;
    assert!(is_readonly_command(&bak));
    assert!(matches!(bak.command, Some(Commands::Backup { .. })));

    let rest = Cli::try_parse_from(["hespa", "restore", "/tmp/hespa.tar.gz"])?;
    assert!(matches!(
        rest.command,
        Some(Commands::Restore {
            stop_daemon: false,
            ..
        })
    ));
    let rest_stop =
        Cli::try_parse_from(["hespa", "restore", "/tmp/hespa.tar.gz", "--stop-daemon"])?;
    assert!(matches!(
        rest_stop.command,
        Some(Commands::Restore {
            stop_daemon: true,
            ..
        })
    ));

    let sandbox = Cli::try_parse_from([
        "hespa",
        "bot",
        "sandbox",
        "coder",
        "docker",
        "--image",
        "hespa-sandbox:latest",
        "--network-none",
    ])?;
    assert!(matches!(
        sandbox.command,
        Some(Commands::Bot {
            action: BotAction::Sandbox {
                ref bot,
                mode: commands::CliSandboxMode::Docker,
                image: Some(ref img),
                network_none: true,
            }
        }) if bot == "coder" && img == "hespa-sandbox:latest"
    ));

    let host_auth = Cli::try_parse_from([
        "hespa",
        "host",
        "auth",
        "mac-studio",
        "--token-env",
        "REMOTE_HESPA_TOKEN",
    ])?;
    assert!(matches!(
        host_auth.command,
        Some(Commands::Host {
            action: HostAction::Auth {
                ref host,
                token_env: Some(ref var),
                clear: false,
            }
        }) if host == "mac-studio" && var == "REMOTE_HESPA_TOKEN"
    ));

    let lib_install = Cli::try_parse_from([
        "hespa",
        "library",
        "install",
        "https://example.com/SKILL.md",
        "--sha",
        "deadbeef",
    ])?;
    assert!(matches!(
        lib_install.command,
        Some(Commands::Library {
            action: LibraryAction::Install {
                ref url,
                sha: Some(ref sha),
            }
        }) if url == "https://example.com/SKILL.md" && sha == "deadbeef"
    ));
    // The skill URL must not leak into the global daemon `--url` option.
    assert!(lib_install.url.is_none());

    let lib_curate = Cli::try_parse_from([
        "hespa",
        "library",
        "curate",
        &id_str,
        "--pin",
        "--unarchive",
    ])?;
    assert!(matches!(
        lib_curate.command,
        Some(Commands::Library {
            action: LibraryAction::Curate {
                id: parsed_id,
                pin: true,
                unpin: false,
                archive: false,
                unarchive: true,
            }
        }) if parsed_id == id
    ));

    let kb_contract =
        Cli::try_parse_from(["hespa", "kanban", "contract", &id_str, "hespa-dev/hespa"])?;
    assert!(matches!(
        kb_contract.command,
        Some(Commands::Kanban {
            action: KanbanAction::Contract {
                task_id,
                ref contract,
            }
        }) if task_id == id && contract == "hespa-dev/hespa"
    ));

    let job_scratch = Cli::try_parse_from([
        "hespa",
        "job",
        "scratch",
        &id_str,
        "--set",
        "last checked commit abc123",
    ])?;
    assert!(matches!(
        job_scratch.command,
        Some(Commands::Job {
            action: JobAction::Scratch {
                ref job_id,
                set: Some(ref text),
            }
        }) if *job_id == id.to_string() && text == "last checked commit abc123"
    ));

    Ok(())
}

#[test]
fn parses_acp_bot_options() -> Result<()> {
    let cli = Cli::try_parse_from([
        "hespa",
        "bot",
        "create",
        "coder",
        "--acp-command",
        "opencode acp --log-level warn",
        "--acp-env",
        "OPENCODE_LOG=1",
    ])?;
    let Some(Commands::Bot {
        action: BotAction::Create { engine, acp, .. },
    }) = cli.command
    else {
        panic!("expected bot create");
    };
    assert!(matches!(engine, commands::CliEngineKind::Claude));
    let cfg = acp.to_config()?.expect("acp config");
    assert_eq!(cfg.command, "opencode");
    assert_eq!(cfg.args, ["acp", "--log-level", "warn"]);
    assert_eq!(cfg.env.get("OPENCODE_LOG").map(String::as_str), Some("1"));

    let cli = Cli::try_parse_from([
        "hespa",
        "bot",
        "update",
        "coder",
        "--engine",
        "acp",
        "--acp-preset",
        "gemini",
    ])?;
    let Some(Commands::Bot {
        action: BotAction::Update { engine, acp, .. },
    }) = cli.command
    else {
        panic!("expected bot update");
    };
    assert!(matches!(engine, Some(commands::CliEngineKind::Acp)));

    // `--isolated-profile on|off|default` for Antigravity bots.
    for (raw, expected) in [
        ("on", commands::CliProfileSetting::On),
        ("off", commands::CliProfileSetting::Off),
        ("default", commands::CliProfileSetting::Default),
    ] {
        let cli = Cli::try_parse_from([
            "hespa",
            "bot",
            "update",
            "agy-bot",
            "--isolated-profile",
            raw,
        ])?;
        let Some(Commands::Bot {
            action: BotAction::Update {
                isolated_profile, ..
            },
        }) = cli.command
        else {
            panic!("expected bot update");
        };
        assert_eq!(isolated_profile, Some(expected));
    }
    assert!(
        Cli::try_parse_from([
            "hespa",
            "bot",
            "update",
            "agy-bot",
            "--isolated-profile",
            "maybe",
        ])
        .is_err()
    );
    assert_eq!(commands::profile_setting_label(Some(true)), "isolated");
    assert_eq!(commands::profile_setting_label(Some(false)), "shared");
    assert_eq!(commands::profile_setting_label(None), "default");
    assert_eq!(
        acp.to_config()?.and_then(|c| c.preset),
        Some("gemini".to_owned())
    );

    // A preset and a command line are mutually exclusive; env needs an agent.
    assert!(
        Cli::try_parse_from([
            "hespa",
            "bot",
            "create",
            "x",
            "--acp-preset",
            "agy",
            "--acp-command",
            "agy acp",
        ])
        .is_err()
    );
    let cli = Cli::try_parse_from(["hespa", "bot", "create", "x", "--acp-env", "A=1"])?;
    let Some(Commands::Bot {
        action: BotAction::Create { acp, .. },
    }) = cli.command
    else {
        panic!("expected bot create");
    };
    assert!(acp.to_config().is_err());
    Ok(())
}

#[test]
fn parses_antigravity_engine_agy_bin_and_memory_remember_forms() -> Result<()> {
    let cli_agy = Cli::try_parse_from([
        "hespa",
        "--agy-bin",
        "/usr/local/bin/agy",
        "bot",
        "create",
        "scout",
        "--engine",
        "agy",
    ])?;
    assert_eq!(cli_agy.agy_bin.as_deref(), Some("/usr/local/bin/agy"));
    assert!(matches!(
        cli_agy.command,
        Some(Commands::Bot {
            action: BotAction::Create {
                ref name,
                engine: commands::CliEngineKind::Antigravity,
                ..
            }
        }) if name == "scout"
    ));

    let cli_full = Cli::try_parse_from([
        "hespa",
        "bot",
        "create",
        "planner",
        "--engine",
        "antigravity",
    ])?;
    assert!(matches!(
        cli_full.command,
        Some(Commands::Bot {
            action: BotAction::Create {
                engine: commands::CliEngineKind::Antigravity,
                ..
            }
        })
    ));

    let mem_note = Cli::try_parse_from(["hespa", "memory", "remember", "Always run clippy"])?;
    assert!(matches!(
        mem_note.command,
        Some(Commands::Memory {
            action: MemoryAction::Remember {
                ref subject,
                predicate: None,
                object: None,
                inferred: false,
                bot: None,
            }
        }) if subject == "Always run clippy"
    ));

    let mem_bot = Cli::try_parse_from([
        "hespa",
        "memory",
        "remember",
        "--bot",
        "coder",
        "Always run clippy",
    ])?;
    assert!(matches!(
        mem_bot.command,
        Some(Commands::Memory {
            action: MemoryAction::Remember { bot: Some(ref bot), .. }
        }) if bot == "coder"
    ));

    let mem_triple = Cli::try_parse_from([
        "hespa",
        "memory",
        "remember",
        "deploy",
        "region",
        "eu-central-1",
    ])?;
    assert!(matches!(
        mem_triple.command,
        Some(Commands::Memory {
            action: MemoryAction::Remember {
                ref subject,
                predicate: Some(ref pred),
                object: Some(ref obj),
                inferred: false,
                bot: None,
            }
        }) if subject == "deploy" && pred == "region" && obj == "eu-central-1"
    ));

    Ok(())
}

#[test]
fn parses_evolve_subcommands() -> Result<()> {
    let id = Uuid::new_v4();
    let id_str = id.to_string();

    let status = Cli::try_parse_from(["hespa", "--json", "evolve", "status"])?;
    assert!(status.json);
    assert!(matches!(
        status.command,
        Some(Commands::Evolve {
            action: EvolveAction::Status
        })
    ));

    let mine = Cli::try_parse_from(["hespa", "evolve", "mine", "--bot", "architect"])?;
    assert!(matches!(
        mine.command,
        Some(Commands::Evolve {
            action: EvolveAction::Mine { bot: Some(ref b) }
        }) if b == "architect"
    ));

    let mine_all = Cli::try_parse_from(["hespa", "evolve", "mine"])?;
    assert!(matches!(
        mine_all.command,
        Some(Commands::Evolve {
            action: EvolveAction::Mine { bot: None }
        })
    ));

    let run = Cli::try_parse_from(["hespa", "evolve", "run", "--bot", "architect"])?;
    assert!(matches!(
        run.command,
        Some(Commands::Evolve {
            action: EvolveAction::Run { ref bot }
        }) if bot == "architect"
    ));

    let approve = Cli::try_parse_from(["hespa", "evolve", "approve", &id_str])?;
    assert!(matches!(
        approve.command,
        Some(Commands::Evolve {
            action: EvolveAction::Approve { candidate_id }
        }) if candidate_id == id
    ));

    let reject = Cli::try_parse_from(["hespa", "evolve", "reject", &id_str])?;
    assert!(matches!(
        reject.command,
        Some(Commands::Evolve {
            action: EvolveAction::Reject { candidate_id }
        }) if candidate_id == id
    ));

    let rollback = Cli::try_parse_from(["hespa", "evolve", "rollback", &id_str])?;
    assert!(matches!(
        rollback.command,
        Some(Commands::Evolve {
            action: EvolveAction::Rollback { candidate_id }
        }) if candidate_id == id
    ));

    let camp_list = Cli::try_parse_from(["hespa", "evolve", "campaign", "list"])?;
    assert!(matches!(
        camp_list.command,
        Some(Commands::Evolve {
            action: EvolveAction::Campaign {
                action: commands_evo::EvolveCampaignAction::List
            }
        })
    ));

    let camp_create = Cli::try_parse_from([
        "hespa",
        "evolve",
        "campaign",
        "create",
        "--name",
        "fts5-perf",
        "--bot",
        "architect",
        "--objective",
        "Minimize SQLite FTS5 p99 latency",
        "--eval",
        "cargo test --workspace",
        "--repo",
        "/tmp/repo",
        "--protect",
        "tests/",
        "--protect",
        "benches/",
        "--max-generations",
        "12",
    ])?;
    assert!(matches!(
        camp_create.command,
        Some(Commands::Evolve {
            action: EvolveAction::Campaign {
                action: commands_evo::EvolveCampaignAction::Create {
                    ref name,
                    ref bot,
                    ref objective,
                    ref eval_cmd,
                    repo_path: Some(ref repo),
                    ref protected_paths,
                    max_generations: 12,
                }
            }
        }) if name == "fts5-perf"
            && bot == "architect"
            && objective == "Minimize SQLite FTS5 p99 latency"
            && eval_cmd == "cargo test --workspace"
            && repo == "/tmp/repo"
            && protected_paths == &vec!["tests/".to_owned(), "benches/".to_owned()]
    ));

    let camp_step = Cli::try_parse_from(["hespa", "evolve", "campaign", "step", &id_str])?;
    assert!(matches!(
        camp_step.command,
        Some(Commands::Evolve {
            action: EvolveAction::Campaign {
                action: commands_evo::EvolveCampaignAction::Step { campaign_id }
            }
        }) if campaign_id == id
    ));

    let camp_delete = Cli::try_parse_from(["hespa", "evolve", "campaign", "delete", &id_str])?;
    assert!(matches!(
        camp_delete.command,
        Some(Commands::Evolve {
            action: EvolveAction::Campaign {
                action: commands_evo::EvolveCampaignAction::Delete { campaign_id }
            }
        }) if campaign_id == id
    ));

    let var_discard = Cli::try_parse_from(["hespa", "evolve", "variant", "discard", &id_str])?;
    assert!(matches!(
        var_discard.command,
        Some(Commands::Evolve {
            action: EvolveAction::Variant {
                action: commands_evo::EvolveVariantAction::Discard { variant_id }
            }
        }) if variant_id == id
    ));

    Ok(())
}

#[test]
fn parses_reminders_delivery_targets_and_time_zones() -> Result<()> {
    let remind = Cli::try_parse_from([
        "hespa",
        "job",
        "remind",
        "tomorrow 09:00",
        "Call the bank",
        "--to",
        "telegram:123",
        "--to",
        "inbox,ntfy",
        "--timezone",
        "Europe/Berlin",
    ])?;
    match remind.command {
        Some(Commands::Job {
            action:
                JobAction::Remind {
                    when,
                    text,
                    deliver_to,
                    bot,
                    timezone,
                    name,
                },
        }) => {
            assert_eq!(when, "tomorrow 09:00");
            assert_eq!(text, "Call the bank");
            assert_eq!(bot, None);
            assert_eq!(name, None);
            assert_eq!(timezone.as_deref(), Some("Europe/Berlin"));
            let targets = commands::parse_deliver_to(&deliver_to)?;
            assert_eq!(
                hespa_proto::DeliveryTarget::join(&targets),
                "telegram:123, inbox, ntfy"
            );
        }
        other => panic!("unexpected parse: {other:?}"),
    }
    assert!(commands::parse_deliver_to(&["pager:1".to_owned()]).is_err());
    assert_eq!(
        commands::reminder_job_name("  Call   the bank  "),
        "remind: Call the bank"
    );

    let digest = Cli::try_parse_from([
        "hespa",
        "job",
        "create",
        "--bot",
        "coder",
        "--name",
        "briefing",
        "--kind",
        "cron",
        "--spec",
        "0 8 * * 1-5",
        "--action",
        "digest",
        "--summarize",
        "--delivery",
        "inbox-on-output",
        "--to",
        "slack:D123",
        "--timezone",
        "America/New_York",
    ])?;
    assert!(matches!(
        digest.command,
        Some(Commands::Job {
            action: JobAction::Create {
                action: commands::CliJobAction::Digest,
                summarize: true,
                ref timezone,
                ref deliver_to,
                ..
            }
        }) if timezone.as_deref() == Some("America/New_York") && deliver_to == &["slack:D123".to_owned()]
    ));
    let quiet = Cli::try_parse_from([
        "hespa",
        "job",
        "update",
        &Uuid::new_v4().to_string(),
        "--delivery",
        "digest",
        "--clear-to",
        "--clear-timezone",
    ])?;
    assert!(matches!(
        quiet.command,
        Some(Commands::Job {
            action: JobAction::Update {
                delivery: Some(commands::CliJobDelivery::Digest),
                clear_to: true,
                clear_timezone: true,
                ..
            }
        })
    ));
    Ok(())
}

#[test]
fn parses_routine_job_subcommands_and_system_actions() -> Result<()> {
    let jid = Uuid::new_v4();
    let jid_str = jid.to_string();
    let cid = Uuid::new_v4();
    let cid_str = cid.to_string();

    // System action: Layer-A skill evolution with no --prompt required (defaults to empty string).
    let evolve_a = Cli::try_parse_from([
        "hespa",
        "job",
        "create",
        "--bot",
        "coder",
        "--name",
        "nightly-evo",
        "--kind",
        "cron",
        "--spec",
        "0 3 * * *",
        "--action",
        "evolve-a",
        "--delivery",
        "inbox-on-output",
    ])?;
    assert!(matches!(
        evolve_a.command,
        Some(Commands::Job {
            action: JobAction::Create {
                ref bot,
                ref name,
                kind: commands::CliJobKind::Cron,
                ref spec,
                ref prompt,
                action: commands::CliJobAction::EvolveA,
                delivery: commands::CliJobDelivery::InboxOnOutput,
                utc: false,
                ..
            }
        }) if bot == "coder"
            && name == "nightly-evo"
            && spec == "0 3 * * *"
            && prompt.is_empty()
    ));

    // System action: Auto Backup with --backup-dir, --keep-last, --utc, --delivery silent.
    let backup = Cli::try_parse_from([
        "hespa",
        "routine",
        "create",
        "--bot",
        "coder",
        "--name",
        "daily-backup",
        "--kind",
        "cron",
        "--spec",
        "0 2 * * *",
        "--action",
        "backup",
        "--backup-dir",
        "/tmp/hespa-backups",
        "--keep-last",
        "14",
        "--delivery",
        "silent",
        "--utc",
    ])?;
    assert!(matches!(
        backup.command,
        Some(Commands::Job {
            action: JobAction::Create {
                ref name,
                action: commands::CliJobAction::Backup,
                backup_dir: Some(ref dir),
                keep_last: Some(14),
                delivery: commands::CliJobDelivery::Silent,
                utc: true,
                ref prompt,
                ..
            }
        }) if name == "daily-backup"
            && dir == std::path::Path::new("/tmp/hespa-backups")
            && prompt.is_empty()
    ));

    // System action: Layer-B code archive + Playbook queue.
    let evolve_b = Cli::try_parse_from([
        "hespa",
        "job",
        "create",
        "--bot",
        "coder",
        "--name",
        "weekly-archive",
        "--kind",
        "cron",
        "--spec",
        "0 4 * * 0",
        "--action",
        "evolve-b",
        "--campaign",
        &cid_str,
        "--delivery",
        "channel-push",
    ])?;
    assert!(matches!(
        evolve_b.command,
        Some(Commands::Job {
            action: JobAction::Create {
                action: commands::CliJobAction::EvolveB,
                campaign: Some(parsed_cid),
                delivery: commands::CliJobDelivery::ChannelPush,
                ..
            }
        }) if parsed_cid == cid
    ));

    let pb_queue = Cli::try_parse_from([
        "hespa",
        "job",
        "create",
        "--bot",
        "coder",
        "--name",
        "drain-rust-playbook",
        "--kind",
        "every",
        "--spec",
        "3600",
        "--action",
        "playbook-queue",
        "--playbook",
        "rust-systems",
    ])?;
    assert!(matches!(
        pb_queue.command,
        Some(Commands::Job {
            action: JobAction::Create {
                action: commands::CliJobAction::PlaybookQueue,
                playbook: Some(ref pb),
                ..
            }
        }) if pb == "rust-systems"
    ));

    let epic_report = Cli::try_parse_from([
        "hespa",
        "job",
        "create",
        "--bot",
        "coder",
        "--name",
        "morning-digest",
        "--kind",
        "cron",
        "--spec",
        "0 7 * * *",
        "--action",
        "epic-report",
        "--board",
        "auth",
    ])?;
    assert!(matches!(
        epic_report.command,
        Some(Commands::Job {
            action: JobAction::Create {
                action: commands::CliJobAction::EpicReport,
                board: Some(ref b),
                ..
            }
        }) if b == "auth"
    ));

    // `hespa job update` with partial fields, clear flags, enable/disable, and timezone toggle.
    let update = Cli::try_parse_from([
        "hespa",
        "job",
        "update",
        &jid_str,
        "--name",
        "ci-watcher-v2",
        "--spec",
        "900",
        "--prompt",
        "Check CI status",
        "--clear-active-hours",
        "--pre-check",
        "git status --porcelain",
        "--delivery",
        "inbox-always",
        "--disable",
        "--utc",
    ])?;
    assert!(matches!(
        update.command,
        Some(Commands::Job {
            action: JobAction::Update {
                job_id,
                name: Some(ref n),
                spec: Some(ref s),
                prompt: Some(ref p),
                active_hours: None,
                clear_active_hours: true,
                pre_check: Some(ref pc),
                clear_pre_check: false,
                delivery: Some(commands::CliJobDelivery::InboxAlways),
                enable: false,
                disable: true,
                utc: true,
                local_tz: false,
                ..
            }
        }) if job_id == jid.to_string()
            && n == "ci-watcher-v2"
            && s == "900"
            && p == "Check CI status"
            && pc == "git status --porcelain"
    ));

    let update_local = Cli::try_parse_from([
        "hespa",
        "job",
        "update",
        &jid_str,
        "--active-hours",
        "08:00-20:00",
        "--clear-pre-check",
        "--enable",
        "--local-tz",
    ])?;
    assert!(matches!(
        update_local.command,
        Some(Commands::Job {
            action: JobAction::Update {
                job_id,
                active_hours: Some(ref ah),
                clear_active_hours: false,
                pre_check: None,
                clear_pre_check: true,
                enable: true,
                disable: false,
                utc: false,
                local_tz: true,
                ..
            }
        }) if job_id == jid.to_string() && ah == "08:00-20:00"
    ));

    // `hespa job run <job_id>` (with --json).
    let run_now = Cli::try_parse_from(["hespa", "--json", "job", "run", &jid_str])?;
    assert!(run_now.json);
    assert!(matches!(
        run_now.command,
        Some(Commands::Job {
            action: JobAction::Run { job_id }
        }) if job_id == jid.to_string()
    ));

    // `hespa job runs [job_id] [--limit 20]`.
    let runs_all = Cli::try_parse_from(["hespa", "job", "runs", "--limit", "50"])?;
    assert!(matches!(
        runs_all.command,
        Some(Commands::Job {
            action: JobAction::Runs {
                job_id: None,
                limit: 50,
            }
        })
    ));

    let runs_one = Cli::try_parse_from(["hespa", "job", "runs", &jid_str, "--json"])?;
    assert!(runs_one.json);
    assert!(matches!(
        runs_one.command,
        Some(Commands::Job {
            action: JobAction::Runs {
                job_id: Some(parsed),
                limit: 20,
            }
        }) if parsed == jid.to_string()
    ));

    Ok(())
}

#[test]
fn parses_session_lifecycle_subcommands() -> Result<()> {
    let sid = Uuid::new_v4();
    let sid_str = sid.to_string();

    let ren = Cli::try_parse_from(["hespa", "session", "rename", &sid_str, "Release prep"])?;
    assert!(matches!(
        ren.command,
        Some(Commands::Session {
            action: SessionAction::Rename {
                ref session,
                ref title,
            }
        }) if *session == sid_str && title == "Release prep"
    ));

    let pin = Cli::try_parse_from(["hespa", "session", "pin", &sid_str])?;
    assert!(matches!(
        pin.command,
        Some(Commands::Session {
            action: SessionAction::Pin {
                ref session,
                unpin: false,
            }
        }) if *session == sid_str
    ));

    let unpin = Cli::try_parse_from(["hespa", "session", "pin", &sid_str, "--unpin"])?;
    assert!(matches!(
        unpin.command,
        Some(Commands::Session {
            action: SessionAction::Pin {
                ref session,
                unpin: true,
            }
        }) if *session == sid_str
    ));

    let arch = Cli::try_parse_from(["hespa", "session", "archive", &sid_str])?;
    assert!(matches!(
        arch.command,
        Some(Commands::Session {
            action: SessionAction::Archive {
                ref session,
                unarchive: false,
            }
        }) if *session == sid_str
    ));

    let unarch = Cli::try_parse_from(["hespa", "session", "archive", &sid_str, "--unarchive"])?;
    assert!(matches!(
        unarch.command,
        Some(Commands::Session {
            action: SessionAction::Archive {
                ref session,
                unarchive: true,
            }
        }) if *session == sid_str
    ));

    let del = Cli::try_parse_from(["hespa", "session", "delete", &sid_str])?;
    assert!(matches!(
        del.command,
        Some(Commands::Session {
            action: SessionAction::Delete { ref session }
        }) if *session == sid_str
    ));

    Ok(())
}

#[test]
fn session_arguments_accept_references_not_only_uuids() -> Result<()> {
    let fork = Cli::try_parse_from(["hespa", "session", "fork", "coder/Refactor", "B"])?;
    assert!(matches!(
        fork.command,
        Some(Commands::Session {
            action: SessionAction::Fork { ref session, .. }
        }) if session == "coder/Refactor"
    ));
    let answer = Cli::try_parse_from(["hespa", "answer", "1a2b", "2"])?;
    assert!(matches!(
        answer.command,
        Some(Commands::Answer { ref session, .. }) if session == "1a2b"
    ));
    let send = Cli::try_parse_from([
        "hespa",
        "send",
        "coder",
        "more",
        "--session",
        "Release prep",
        "--steer",
    ])?;
    assert!(matches!(
        send.command,
        Some(Commands::Send {
            session: Some(ref s),
            steer: true,
            ..
        }) if s == "Release prep"
    ));
    let goal = Cli::try_parse_from(["hespa", "goal", "status", "coder"])?;
    assert!(matches!(
        goal.command,
        Some(Commands::Goal {
            action: GoalActionCmd::Status { ref session }
        }) if session == "coder"
    ));
    let help = Cli::try_parse_from(["hespa", "export", "--help"])
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(help.contains(SESSION_REF_HELP), "{help}");
    Ok(())
}

#[test]
fn parses_worktree_session_commands() -> Result<()> {
    let diff = Cli::try_parse_from(["hespa", "--json", "diff", "coder/Refactor", "--stat"])?;
    assert!(diff.json);
    assert!(matches!(
        diff.command,
        Some(Commands::Diff { ref session, stat: true }) if session == "coder/Refactor"
    ));

    let merge = Cli::try_parse_from(["hespa", "merge", "1a2b", "--rebase", "--yes"])?;
    assert!(matches!(
        merge.command,
        Some(Commands::Merge { ref session, rebase: true, yes: true }) if session == "1a2b"
    ));
    let merge = Cli::try_parse_from(["hespa", "merge", "Refactor"])?;
    assert!(matches!(
        merge.command,
        Some(Commands::Merge {
            rebase: false,
            yes: false,
            ..
        })
    ));

    let discard = Cli::try_parse_from(["hespa", "discard", "Refactor", "-y"])?;
    assert!(matches!(
        discard.command,
        Some(Commands::Discard { yes: true, .. })
    ));

    let pr = Cli::try_parse_from([
        "hespa", "pr", "Refactor", "--title", "Fix auth", "--body", "Details",
    ])?;
    assert!(matches!(
        pr.command,
        Some(Commands::Pr {
            title: Some(ref t),
            body: Some(ref b),
            ..
        }) if t == "Fix auth" && b == "Details"
    ));
    assert!(matches!(
        Cli::try_parse_from(["hespa", "pr", "Refactor"])?.command,
        Some(Commands::Pr {
            title: None,
            body: None,
            ..
        })
    ));
    Ok(())
}

#[test]
fn parses_rewind_follow_and_copy() -> Result<()> {
    let list = Cli::try_parse_from(["hespa", "rewind", "coder", "--list"])?;
    assert!(matches!(
        list.command,
        Some(Commands::Rewind {
            list: true,
            to: None,
            yes: false,
            ..
        })
    ));
    let to = Cli::try_parse_from(["hespa", "rewind", "coder", "--to", "2", "--yes"])?;
    assert!(matches!(
        to.command,
        Some(Commands::Rewind {
            to: Some(ref t),
            yes: true,
            ..
        }) if t == "2"
    ));
    assert!(Cli::try_parse_from(["hespa", "rewind", "coder", "--list", "--to", "1"]).is_err());

    let follow = Cli::try_parse_from(["hespa", "follow", "coder"])?;
    assert!(matches!(
        follow.command,
        Some(Commands::Follow { history, .. })
            if history == commands_session::DEFAULT_FOLLOW_HISTORY
    ));
    let follow = Cli::try_parse_from(["hespa", "follow", "coder", "--history", "0"])?;
    assert!(matches!(
        follow.command,
        Some(Commands::Follow { history: 0, .. })
    ));

    let history = Cli::try_parse_from(["hespa", "history", "coder"])?;
    assert!(matches!(
        history.command,
        Some(Commands::History { limit, before: None, .. })
            if limit == commands_session::DEFAULT_HISTORY_LIMIT
    ));
    let history = Cli::try_parse_from([
        "hespa", "history", "coder", "--before", "120", "--limit", "10",
    ])?;
    assert!(matches!(
        history.command,
        Some(Commands::History {
            limit: 10,
            before: Some(120),
            ..
        })
    ));

    let history = Cli::try_parse_from(["hespa", "history", "coder", "--around", "77"])?;
    assert!(matches!(
        history.command,
        Some(Commands::History {
            around: Some(77),
            before: None,
            after: None,
            ..
        })
    ));
    let history = Cli::try_parse_from(["hespa", "history", "coder", "--after", "5"])?;
    assert!(matches!(
        history.command,
        Some(Commands::History { after: Some(5), .. })
    ));
    // One page at a time.
    assert!(
        Cli::try_parse_from(["hespa", "history", "coder", "--before", "9", "--after", "5"])
            .is_err()
    );
    assert!(
        Cli::try_parse_from(["hespa", "history", "coder", "--after", "5", "--around", "9"])
            .is_err()
    );

    let copy = Cli::try_parse_from(["hespa", "copy", "coder", "--print"])?;
    assert!(matches!(
        copy.command,
        Some(Commands::Copy { ref session, print: true }) if session == "coder"
    ));
    assert!(Cli::try_parse_from(["hespa", "copy"]).is_err());
    Ok(())
}

#[test]
fn parses_completions_and_man() -> Result<()> {
    let cli = Cli::try_parse_from(["hespa", "completions", "zsh"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Completions {
            shell: clap_complete::Shell::Zsh
        })
    ));
    assert!(is_readonly_command(&cli));
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        assert!(Cli::try_parse_from(["hespa", "completions", shell]).is_ok());
    }
    assert!(Cli::try_parse_from(["hespa", "completions", "tcsh"]).is_err());
    assert!(Cli::try_parse_from(["hespa", "completions"]).is_err());

    let cli = Cli::try_parse_from(["hespa", "man"])?;
    assert!(matches!(cli.command, Some(Commands::Man { out_dir: None })));
    let cli = Cli::try_parse_from(["hespa", "man", "--out-dir", "pages"])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Man { out_dir: Some(ref dir) }) if dir == &PathBuf::from("pages")
    ));
    assert!(is_readonly_command(&cli));
    Ok(())
}

#[test]
fn parses_openai_compatible_bot_and_models_commands() -> Result<()> {
    let cli = Cli::try_parse_from([
        "hespa",
        "bot",
        "create",
        "venice",
        "--engine",
        "openai-compatible",
        "--base-url",
        "https://api.example.com/v1",
        "--api-key-stdin",
        "--model",
        "coder",
    ])?;
    assert!(matches!(
        cli.command,
        Some(Commands::Bot {
            action: BotAction::Create {
                engine: commands::CliEngineKind::OpenaiCompatible,
                api_key_stdin: true,
                api_key_env: None,
                base_url: Some(_),
                ..
            }
        })
    ));
    // The key never travels in argv: `--api-key-stdin` and `--api-key-env` are exclusive.
    assert!(
        Cli::try_parse_from([
            "hespa",
            "bot",
            "create",
            "x",
            "--engine",
            "endpoint",
            "--api-key-stdin",
            "--api-key-env",
            "K",
        ])
        .is_err()
    );
    let update = Cli::try_parse_from(["hespa", "bot", "update", "venice", "--clear-api-key"])?;
    assert!(matches!(
        update.command,
        Some(Commands::Bot {
            action: BotAction::Update {
                clear_api_key: true,
                ..
            }
        })
    ));

    let models = Cli::try_parse_from([
        "hespa",
        "--json",
        "models",
        "list",
        "--base-url",
        "http://localhost:11434/v1",
        "--refresh",
    ])?;
    assert!(models.json);
    assert!(matches!(
        models.command,
        Some(Commands::Models {
            action: commands::ModelsAction::List { refresh: true, .. }
        })
    ));
    Ok(())
}

#[test]
fn bot_update_auth_mode_switches_to_and_keeps_endpoints() -> Result<()> {
    use hespa_proto::AuthMode;
    let endpoint = commands::updated_auth_mode(
        &AuthMode::Subscription,
        true,
        Some("https://api.example.com/v1/models"),
        None,
    )?;
    assert_eq!(
        endpoint,
        AuthMode::CustomEndpoint {
            base_url: "https://api.example.com/v1".to_owned(),
            api_key_env: String::new(),
        }
    );
    // Only the key variable changes; the URL stays.
    let rekeyed = commands::updated_auth_mode(&endpoint, false, None, Some("VENICE_API_KEY"))?;
    assert_eq!(
        rekeyed,
        AuthMode::CustomEndpoint {
            base_url: "https://api.example.com/v1".to_owned(),
            api_key_env: "VENICE_API_KEY".to_owned(),
        }
    );
    assert!(commands::updated_auth_mode(&AuthMode::Subscription, true, None, None).is_err());
    Ok(())
}

/// Found by the feature audit: `memory list`, `hespa ps` and Needs You show 8-character
/// ids, but `memory forget`, `kanban show/move` and `job runs` only took full UUIDs.
#[test]
fn id_prefixes_resolve_to_exactly_one_id() {
    use crate::commands_v04::resolve_id_prefix;
    let a = Uuid::parse_str("d3ba22bd-f38a-4105-98d0-3ba26e6edb13").unwrap();
    let b = Uuid::parse_str("d3ba9999-0000-4000-8000-000000000000").unwrap();
    let c = Uuid::parse_str("de48fad3-d9d7-410c-b804-74a057c9ef50").unwrap();
    let ids = [a, b, c];
    assert_eq!(resolve_id_prefix("d3ba22bd", &ids, "fact").unwrap(), a);
    assert_eq!(resolve_id_prefix("DE48", &ids, "fact").unwrap(), c);
    assert_eq!(resolve_id_prefix("d3ba22bd-f38a", &ids, "fact").unwrap(), a);
    let ambiguous = resolve_id_prefix("d3ba", &ids, "fact").unwrap_err();
    assert!(
        ambiguous.to_string().contains("matches 2 facts"),
        "{ambiguous}"
    );
    assert!(resolve_id_prefix("ffff", &ids, "fact").is_err());
    assert!(resolve_id_prefix("not-hex", &ids, "fact").is_err());
    assert!(resolve_id_prefix("", &ids, "fact").is_err());
}
