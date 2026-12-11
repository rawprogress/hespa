//! Property tests for the daemon's path containment checks and name sanitizers
//! (`@file:`/`@folder:` context references, deliverable scanning, `channel_send` files,
//! knowledge documents and the vault, playbook documents) plus small text parsers that
//! take engine or git output.
//!
//! The filesystem fixture mixes everything that matters for containment: `..`, `.`,
//! symlinks to directories and files outside the workspace, a dangling link, links that
//! stay inside and sensitive files. Properties: a resolved path always lies inside the
//! canonical root, no outside bytes or directory entries are ever returned, sanitized
//! names are a single plain path component, and nothing panics.
//!
//! Raise the case counts locally with `PROPTEST_CASES=5000 cargo test -p hespa-daemon --lib proptests`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Component, Path, PathBuf};

use proptest::prelude::*;

use crate::context_refs::{expand_context_refs, is_sensitive_path, resolve_contained_path};
use crate::deliverables::scan_deliverables;
use crate::manager::channel_send::resolve_channel_file;

const SECRET: &str = "outside-secret-bytes";
/// A file name that only exists outside the workspace (never in generated paths).
const OUTSIDE_ONLY: &str = "zz-outside-only.pdf";

struct Jail {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    ws: PathBuf,
}

fn jail() -> Jail {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let outside = root.join("outside");
    fs::create_dir_all(outside.join("sub")).unwrap();
    for name in ["secret.pdf", "secret.md", OUTSIDE_ONLY] {
        fs::write(outside.join(name), SECRET).unwrap();
    }
    let ws = root.join("ws");
    fs::create_dir_all(ws.join("a/b")).unwrap();
    fs::write(ws.join("report.pdf"), "report").unwrap();
    fs::write(ws.join("notes.md"), "notes").unwrap();
    fs::write(ws.join("a/b/chart.png"), "png").unwrap();
    fs::write(ws.join(".env"), SECRET).unwrap();
    let link =
        |target: &Path, name: &str| std::os::unix::fs::symlink(target, ws.join(name)).unwrap();
    link(&outside, "dir_out");
    link(&outside.join("secret.pdf"), "file_out.pdf");
    link(&outside.join("missing.pdf"), "dangling.pdf");
    link(&ws.join("a"), "dir_in");
    link(Path::new("a/b/chart.png"), "file_in.png");
    std::os::unix::fs::symlink(Path::new("../../../outside"), ws.join("a/b/up_out")).unwrap();
    Jail {
        _tmp: tmp,
        root,
        ws,
    }
}

fn component() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "..",
        "..",
        ".",
        "",
        "a",
        "b",
        "report.pdf",
        "notes.md",
        "chart.png",
        ".env",
        "dir_out",
        "file_out.pdf",
        "dangling.pdf",
        "dir_in",
        "file_in.png",
        "up_out",
        "secret.pdf",
        "secret.md",
        "sub",
        "ws",
        "outside",
        "~",
    ])
}

/// `(base, components)`: relative (0), rooted at the workspace (1) or at the temp root (2).
fn request() -> impl Strategy<Value = (u8, Vec<&'static str>)> {
    (
        0u8..3,
        prop_oneof![
            3 => prop::collection::vec(component(), 1..4),
            1 => prop::collection::vec(component(), 4..8),
        ],
    )
}

fn build(jail: &Jail, (base, parts): &(u8, Vec<&'static str>)) -> String {
    let rel = parts.join("/");
    match base {
        0 => rel,
        1 => format!("{}/{rel}", jail.ws.display()),
        _ => format!("{}/{rel}", jail.root.display()),
    }
}

fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config
}

/// The part of an expanded message that came from disk (the echoed request is excluded).
fn attached(expanded: &str) -> &str {
    expanded
        .split_once("--- Attached Context ---")
        .map_or("", |(_, rest)| rest)
}

proptest! {
    #![proptest_config(config(96))]

    #[test]
    fn context_ref_paths_stay_in_the_workspace(req in request()) {
        let jail = jail();
        let raw = build(&jail, &req);
        if let Ok(path) = resolve_contained_path(&jail.ws, &raw) {
            prop_assert!(path.starts_with(&jail.ws), "{raw} -> {}", path.display());
            prop_assert!(!is_sensitive_path(&path));
        }
    }

    #[test]
    fn context_refs_never_attach_outside_content(file in request(), folder in request()) {
        let jail = jail();
        let message = format!("look @file:{} and @folder:{}", build(&jail, &file), build(&jail, &folder));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let expanded = rt.block_on(expand_context_refs(&message, &jail.ws));
        let disk = attached(&expanded);
        prop_assert!(!disk.contains(SECRET), "leaked outside bytes for {message}");
        prop_assert!(!disk.contains(OUTSIDE_ONLY), "listed an outside directory for {message}");
    }

    #[test]
    fn channel_files_stay_in_the_workspace(req in request()) {
        let jail = jail();
        let raw = build(&jail, &req);
        if let Ok(file) = resolve_channel_file(&raw, Some(&jail.ws)) {
            prop_assert!(file.path.starts_with(&jail.ws), "{raw} -> {}", file.path.display());
            prop_assert!(file.path.is_file());
            prop_assert!(!is_sensitive_path(&file.path));
            prop_assert_ne!(fs::read_to_string(&file.path).unwrap_or_default(), SECRET);
        }
    }

    #[test]
    fn scanned_deliverables_stay_in_the_workspace(
        reqs in prop::collection::vec(request(), 1..5),
        wrap in prop::collection::vec(prop::sample::select(vec![
            "{}", "`{}`", "[file]({})", "<{}>", "\"{}\"", "{}.", "({})", "**{}**", "{},", "\n```\n{}\n```\n",
        ]), 5),
    ) {
        let jail = jail();
        let text = reqs
            .iter()
            .zip(wrap.iter().cycle())
            .map(|(req, w)| w.replace("{}", &build(&jail, req)))
            .collect::<Vec<_>>()
            .join(" ");
        for found in scan_deliverables(&text, &jail.ws) {
            prop_assert!(found.path.starts_with(&jail.ws), "{text} -> {}", found.path.display());
            prop_assert!(!is_sensitive_path(&found.path));
            prop_assert_ne!(fs::read_to_string(&found.path).unwrap_or_default(), SECRET);
        }
    }

    #[test]
    fn deliverable_scanner_never_panics_on_arbitrary_text(text in any::<String>()) {
        let jail = jail();
        let _ = scan_deliverables(&text, &jail.ws);
    }

    #[test]
    fn knowledge_doc_names_are_single_plain_components(raw in prop_oneof![
        any::<String>(),
        "[a-zA-Z0-9 ._/\\\\-]{0,12}(\\.md|\\.MD)?",
        // Multi-byte characters right before a would-be `.md` suffix.
        ("[a-z]{0,3}", prop::sample::select(vec!["é", "€", "😀", "\u{301}"]))
            .prop_map(|(p, c)| format!("{p}{c}")),
    ]) {
        if let Ok(slug) = crate::knowledge::sanitize_doc_name(&raw) {
            prop_assert!(!slug.is_empty());
            prop_assert!(slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'), "{slug}");
            let file = format!("{slug}.md");
            let mut comps = Path::new(&file).components();
            prop_assert!(matches!((comps.next(), comps.next()), (Some(Component::Normal(_)), None)));
        }
    }

    #[test]
    fn vault_reads_stay_in_the_vault(req in request()) {
        let jail = jail();
        let rel = req.1.join("/");
        let data_dir = jail.root.join("data");
        let name = format!("{}{rel}", hespa_proto::KNOWLEDGE_VAULT_PREFIX);
        if let Ok(doc) = crate::knowledge::read_doc(&data_dir, Some(&jail.ws), &name) {
            prop_assert_ne!(doc.content.trim(), SECRET, "{}", name);
        }
        // Shared documents: the name is sanitized into the knowledge directory.
        let _ = crate::knowledge::read_doc(&data_dir, None, &rel);
    }

    #[test]
    fn playbook_names_and_docs_stay_in_the_playbook(
        name in prop_oneof![any::<String>(), component().prop_map(str::to_owned), Just("pb".to_owned())],
        rel in prop_oneof![
            any::<String>(),
            prop::collection::vec(component(), 1..4).prop_map(|p| p.join("/")),
            prop::sample::select(vec!["PLAYBOOK.md", "guides/x.md", "observations/../../outside/secret.md", "guides/..%2f..%2fsecret.md"]).prop_map(str::to_owned),
        ],
    ) {
        let jail = jail();
        let root = jail.root.join("playbooks");
        fs::create_dir_all(root.join("pb/guides")).unwrap();
        fs::write(root.join("pb/PLAYBOOK.md"), "handbook").unwrap();
        fs::write(root.join("secret.md"), SECRET).unwrap();
        if let Ok(slug) = crate::playbooks::sanitize_playbook_slug(&name) {
            let mut comps = Path::new(&slug).components();
            prop_assert!(matches!((comps.next(), comps.next()), (Some(Component::Normal(_)), None)), "{slug}");
            prop_assert!(!slug.contains(['/', '\\']));
        }
        if let Ok(content) = crate::playbooks::store::read_playbook_doc(&root, &name, &rel) {
            prop_assert_ne!(content.trim(), SECRET, "{} / {}", name, rel);
        }
    }

    #[test]
    fn git_porcelain_parser_never_panics(text in prop_oneof![
        any::<String>(),
        prop::collection::vec("([ MADRCU?!]{2} [^\n]{0,12}|[^\n]{0,5})", 0..6).prop_map(|l| l.join("\n")),
    ]) {
        let _ = crate::evolution::archive::parse_porcelain_paths(&text);
    }
}

/// TOML-shaped text mixing real sections and keys, unknown and misspelled keys,
/// non-ASCII quoted keys and wrongly typed values.
fn config_toml() -> impl Strategy<Value = String> {
    let header = prop::sample::select(vec![
        "[[routes]]",
        "[jobs]",
        "[telegram]",
        "[discord]",
        "[matrix]",
        "[email]",
        "[knowledge]",
        "[notifications]",
        "[remote]",
        "[network]",
        "[[webhooks]]",
        "[voice]",
        "[retention]",
        "[log]",
        "[engine]",
        "[tui]",
        "[\"ünïcödé\"]",
        "[routes]",
        "[[jobs]]",
    ]);
    let key = prop::sample::select(vec![
        "config_version",
        "theme",
        "daemon_bind",
        "bots_dir",
        "channel",
        "chat",
        "user",
        "bot",
        "inbox",
        "mirror",
        "deliver_to",
        "enabled",
        "token",
        "allowed_chats",
        "vault_path",
        "routs",
        "chnnel",
        "\"😀\"",
        "\"a.b\"",
        "x",
        "max_age_days",
        "level",
    ]);
    let value = prop_oneof![
        Just("true".to_owned()),
        Just("[]".to_owned()),
        Just("{}".to_owned()),
        any::<i64>().prop_map(|n| n.to_string()),
        "\"[^\"\\\\\n]{0,10}\"",
        Just("[\"inbox\", \"telegram:-100\", \"bogus:\"]".to_owned()),
        Just("{ a = 1 }".to_owned()),
        Just("1979-05-27T07:32:00Z".to_owned()),
    ];
    let line = prop_oneof![
        2 => (key, value).prop_map(|(k, v)| format!("{k} = {v}")),
        1 => header.prop_map(str::to_owned),
        1 => "[^\n]{0,12}",
    ];
    prop::collection::vec(line, 0..14).prop_map(|lines| lines.join("\n"))
}

proptest! {
    #![proptest_config(config(128))]

    #[test]
    fn config_check_never_panics_and_points_into_the_file(raw in prop_oneof![config_toml(), any::<String>()]) {
        let lines = u32::try_from(raw.lines().count()).unwrap_or(u32::MAX).max(1);
        match crate::config_validate::check_config_toml("config.toml", &raw) {
            Ok(checked) => {
                for issue in &checked.issues {
                    if let Some(line) = issue.line {
                        prop_assert!(line >= 1 && line <= lines + 1, "{:?} in\n{}", issue, raw);
                    }
                }
            }
            Err(issue) => {
                if let Some(line) = issue.line {
                    prop_assert!(line >= 1 && line <= lines + 1, "{:?} in\n{}", issue, raw);
                }
            }
        }
        let _ = crate::config_validate::check_repo_manifest(".hespa.toml", &raw);
    }
}
