//! Property tests for the ACP `fs/read_text_file` / `fs/write_text_file` workspace jail.
//!
//! Paths are built from components that matter for containment (`..`, `.`, empty
//! segments, symlinks to directories and files outside the workspace, a dangling symlink
//! pointing outside, symlinks that stay inside, names that do not exist yet). Properties:
//! a resolved path always lies inside the canonical workspace, reads never return bytes
//! of a file outside it, and writes never create or modify anything outside it.
#![cfg(unix)]
// Test-only helpers outside `#[test]` functions panic on fixture setup errors by design.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use hespa_engine::acp::fs::{
    read_text_file, resolve_read_path, resolve_write_path, write_text_file,
};
use proptest::prelude::*;
use serde_json::json;

const SECRET: &str = "outside-secret";

struct Jail {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    ws: PathBuf,
}

/// `<tmp>/outside/{secret.txt,sub/}` and `<tmp>/ws/` with links in and out.
fn jail() -> Jail {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let outside = root.join("outside");
    fs::create_dir_all(outside.join("sub")).unwrap();
    fs::write(outside.join("secret.txt"), SECRET).unwrap();
    let ws = root.join("ws");
    fs::create_dir_all(ws.join("a/b")).unwrap();
    fs::write(ws.join("a/b/file.txt"), "inside").unwrap();
    fs::write(ws.join("top.txt"), "top").unwrap();
    let link =
        |target: &Path, name: &str| std::os::unix::fs::symlink(target, ws.join(name)).unwrap();
    link(&outside, "dir_out");
    link(&outside.join("secret.txt"), "file_out");
    link(&outside.join("missing.txt"), "dangling_out");
    link(&outside.join("nodir/x.txt"), "dangling_deep_out");
    link(&ws.join("a"), "dir_in");
    link(Path::new("a/b/file.txt"), "file_in_rel");
    std::os::unix::fs::symlink(Path::new("../../../outside"), ws.join("a/b/up_out")).unwrap();
    Jail {
        _tmp: tmp,
        root,
        ws,
    }
}

/// Recursive listing of everything outside the workspace (path -> contents or link target).
fn outside_state(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                out.insert(
                    path.clone(),
                    format!("-> {}", fs::read_link(&path).unwrap().display()),
                );
            } else if meta.is_dir() {
                out.insert(path.clone(), "<dir>".to_owned());
                walk(&path, out);
            } else {
                out.insert(path.clone(), fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    let mut out = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap().flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|n| n == "ws") {
            continue;
        }
        out.insert(path.clone(), "<top>".to_owned());
        walk(&path, &mut out);
    }
    out
}

fn component() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "..",
        "..",
        ".",
        "",
        "a",
        "b",
        "file.txt",
        "top.txt",
        "dir_out",
        "file_out",
        "dangling_out",
        "dangling_deep_out",
        "dir_in",
        "file_in_rel",
        "up_out",
        "secret.txt",
        "sub",
        "new.txt",
        "new_dir",
        "ws",
        "outside",
    ])
}

/// An absolute path rooted at the workspace, the temp root or `/`.
fn request_path() -> impl Strategy<Value = (u8, Vec<&'static str>)> {
    // Short paths dominate so the default case count reliably hits single-link cases.
    (
        0u8..3,
        prop_oneof![
            3 => prop::collection::vec(component(), 0..3),
            1 => prop::collection::vec(component(), 3..7),
        ],
    )
}

fn build(jail: &Jail, (base, parts): &(u8, Vec<&'static str>)) -> PathBuf {
    let base = match base {
        0 | 1 => jail.ws.clone(),
        _ => jail.root.clone(),
    };
    PathBuf::from(format!("{}/{}", base.display(), parts.join("/")))
}

fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Found by `writes_never_touch_anything_outside`: a write through a dangling symlink
/// created its target outside the workspace.
#[test]
fn write_through_dangling_symlink_is_refused() {
    let jail = jail();
    let rt = runtime();
    let err = rt
        .block_on(write_text_file(
            &jail.ws,
            &json!({"path": jail.ws.join("dangling_out"), "content": "x"}),
        ))
        .unwrap_err();
    assert!(err.message.contains("outside"), "{}", err.message);
    assert!(!jail.root.join("outside/missing.txt").exists());
    assert!(resolve_write_path(&jail.ws, &jail.ws.join("dangling_out")).is_err());
    assert!(resolve_write_path(&jail.ws, &jail.ws.join("dangling_out/x.txt")).is_err());
}

proptest! {
    #![proptest_config(config(96))]

    #[test]
    fn resolved_paths_never_leave_the_workspace(req in request_path()) {
        let jail = jail();
        let path = build(&jail, &req);
        if let Ok(resolved) = resolve_read_path(&jail.ws, &path) {
            prop_assert!(resolved.starts_with(&jail.ws), "{} -> {}", path.display(), resolved.display());
        }
        if let Ok(resolved) = resolve_write_path(&jail.ws, &path) {
            prop_assert!(resolved.starts_with(&jail.ws), "{} -> {}", path.display(), resolved.display());
            prop_assert!(resolved != jail.ws);
        }
    }

    #[test]
    fn reads_never_return_outside_bytes(req in request_path()) {
        let jail = jail();
        let path = build(&jail, &req);
        let rt = runtime();
        if let Ok(val) = rt.block_on(read_text_file(&jail.ws, &json!({"path": path}))) {
            let content = val.get("content").and_then(|c| c.as_str()).unwrap_or_default();
            prop_assert!(!content.contains(SECRET), "read {} leaked the outside file", path.display());
        }
    }

    #[test]
    fn writes_never_touch_anything_outside(reqs in prop::collection::vec(request_path(), 1..4)) {
        let jail = jail();
        let before = outside_state(&jail.root);
        let rt = runtime();
        for req in &reqs {
            let path = build(&jail, req);
            let _ = rt.block_on(write_text_file(&jail.ws, &json!({"path": path, "content": "pwned"})));
            let after = outside_state(&jail.root);
            prop_assert_eq!(&before, &after, "write to {} changed files outside the workspace", path.display());
        }
    }
}
