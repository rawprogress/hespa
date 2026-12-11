//! Self-updater tests. No network: releases come from in-memory fixtures or a
//! loopback axum server, and signatures use a throwaway test key.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hespa_proto::{InstallMethod, UpdateConfig, UpdatePhase, UpdateStatus};

use super::config_edit::with_update_auto;
use super::install::{InstallProbe, detect_install_method, manual_command};
use super::release::{
    LatestRelease, ReleaseAsset, ReleaseInfo, ReleaseSource, newer_stable_version,
    normalize_repo_slug, parse_version, repo_slug_from_url,
};
use super::service::{UpdateCommand, UpdateHost, UpdatePolicy, Updater, UpdaterOptions};
use super::state::{
    self, BootDecision, MAX_BOOT_ATTEMPTS, PendingVerification, PersistedState, StartupAction,
    decide_boot, install_binary, prev_path, startup_guard, swap_with_prev,
};
use super::verify::{
    extract_hespa_binary, parse_checksums, sha256_hex, verify_archive_checksum, verify_signature,
    version_output_matches,
};
use super::{UpdateError, is_truthy, truncate_notes};

const FIXTURE_ARCHIVE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/update/hespa-v9.9.9-test-target.tar.gz"
));
const FIXTURE_SUMS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/update/SHA256SUMS.txt"
));
const FIXTURE_SIG: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/update/SHA256SUMS.txt.minisig"
));
const FIXTURE_PUBKEY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/update/test-key.pub"
));
const FIXTURE_ARCHIVE_NAME: &str = "hespa-v9.9.9-test-target.tar.gz";
/// The real release key: the fixtures are deliberately not signed by it.
const OTHER_PUBKEY: &str = "RWQwCpJHimub+6+v4itpBB3IhqM0OH4oW2AAQaabpqbuLAv0O2dnM01a";

fn release(tag: &str) -> ReleaseInfo {
    ReleaseInfo {
        tag_name: tag.to_owned(),
        body: Some("## Added\n- Shiny things".to_owned()),
        html_url: Some(format!("https://example.invalid/releases/{tag}")),
        draft: false,
        prerelease: false,
        assets: Vec::new(),
    }
}

// ----------------------------------------------------------------------------
// Versions & repository slugs
// ----------------------------------------------------------------------------

#[test]
fn semver_compare_only_accepts_strictly_newer_stable_releases() {
    assert_eq!(
        newer_stable_version("0.4.0", &release("v0.5.0")).map(|v| v.to_string()),
        Some("0.5.0".to_owned())
    );
    assert!(newer_stable_version("0.4.0", &release("v0.4.0")).is_none());
    assert!(newer_stable_version("0.4.1", &release("v0.4.0")).is_none());
    assert!(newer_stable_version("0.4.0", &release("0.10.0")).is_some());
    assert!(newer_stable_version("0.4.0", &release("v0.5.0-rc.1")).is_none());

    let mut pre = release("v0.6.0");
    pre.prerelease = true;
    assert!(newer_stable_version("0.4.0", &pre).is_none());
    let mut draft = release("v0.6.0");
    draft.draft = true;
    assert!(newer_stable_version("0.4.0", &draft).is_none());
    assert!(newer_stable_version("0.4.0", &release("nightly")).is_none());
    assert_eq!(
        parse_version(" v1.2.3 ").map(|v| v.to_string()),
        Some("1.2.3".to_owned())
    );
}

#[test]
fn repo_slug_parsing_rejects_garbage() {
    assert_eq!(
        repo_slug_from_url("https://github.com/acme/hespa.git").as_deref(),
        Some("acme/hespa")
    );
    assert_eq!(
        repo_slug_from_url("https://github.com/acme/hespa/").as_deref(),
        Some("acme/hespa")
    );
    assert!(repo_slug_from_url("https://example.com/acme/hespa").is_none());
    assert_eq!(
        normalize_repo_slug("fork-owner/hespa").as_deref(),
        Some("fork-owner/hespa")
    );
    assert!(normalize_repo_slug("../etc").is_none());
    assert!(normalize_repo_slug("a/b/c").is_none());
    assert!(normalize_repo_slug("a b/c").is_none());
    assert!(super::release::resolve_repo(None).is_some());
}

#[test]
fn archive_name_matches_release_workflow() {
    assert_eq!(
        release("v1.2.3").archive_name("x86_64-unknown-linux-gnu"),
        "hespa-v1.2.3-x86_64-unknown-linux-gnu.tar.gz"
    );
    assert_eq!(
        release("1.2.3").archive_name("aarch64-apple-darwin"),
        "hespa-v1.2.3-aarch64-apple-darwin.tar.gz"
    );
    // Linux ARM builds on the native arm64 runner and maps 1:1 from the build target.
    assert_eq!(
        release("v1.2.3").archive_name("aarch64-unknown-linux-gnu"),
        "hespa-v1.2.3-aarch64-unknown-linux-gnu.tar.gz"
    );
    // Static musl builds are separate assets; a musl binary updates to the musl archive.
    assert_eq!(
        release("v1.2.3").archive_name("x86_64-unknown-linux-musl"),
        "hespa-v1.2.3-x86_64-unknown-linux-musl.tar.gz"
    );
    assert_eq!(
        release("v1.2.3").archive_name("aarch64-unknown-linux-musl"),
        "hespa-v1.2.3-aarch64-unknown-linux-musl.tar.gz"
    );
    assert!(!super::BUILD_TARGET.is_empty() && super::BUILD_TARGET != "unknown");
}

/// Every target published by release.yml, gnu and musl side by side.
const RELEASE_TARGETS: [&str; 6] = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
];

#[test]
fn each_target_resolves_exactly_its_own_archive_and_checksum() {
    let mut rel = release("v1.2.3");
    let mut sums = String::new();
    let extra = [
        "hespa.rb",
        "hespa-v1.2.3-sbom.cdx.json",
        "SHA256SUMS.txt",
        "SHA256SUMS.txt.minisig",
    ];
    let names: Vec<String> = RELEASE_TARGETS
        .iter()
        .map(|t| rel.archive_name(t))
        .chain(extra.iter().map(|n| (*n).to_owned()))
        .collect();
    for (i, name) in names.iter().enumerate() {
        rel.assets.push(ReleaseAsset {
            name: name.clone(),
            browser_download_url: format!("https://example.invalid/{name}"),
            size: 1,
        });
        if name.ends_with(".tar.gz") || name.ends_with(".rb") || name.ends_with(".cdx.json") {
            sums.push_str(&format!("{:064x}  {name}\n", i + 1));
        }
    }
    let parsed = parse_checksums(&sums);
    for (i, target) in RELEASE_TARGETS.iter().enumerate() {
        let name = rel.archive_name(target);
        let asset = rel.asset(&name).unwrap();
        assert_eq!(asset.name, name);
        assert!(
            asset
                .browser_download_url
                .ends_with(&format!("-{target}.tar.gz"))
        );
        assert_eq!(parsed.get(&name), Some(&format!("{:064x}", i + 1)));
    }
    // The gnu name is a prefix of nothing and the musl name never matches a gnu asset.
    assert!(
        rel.asset("hespa-v1.2.3-x86_64-unknown-linux.tar.gz")
            .is_none()
    );
    assert!(
        rel.asset(&rel.archive_name("riscv64gc-unknown-linux-musl"))
            .is_none()
    );
}

#[test]
fn notes_truncation_respects_char_boundaries() {
    let long = "ä".repeat(10_000);
    let out = truncate_notes(&long, 8 * 1024);
    assert!(out.len() <= 8 * 1024 + 8);
    assert!(out.ends_with('…'));
    assert_eq!(truncate_notes("  short  ", 100), "short");
}

// ----------------------------------------------------------------------------
// Install-method detection
// ----------------------------------------------------------------------------

fn probe(exe: &str, writable: bool) -> InstallProbe {
    InstallProbe {
        exe: PathBuf::from(exe),
        cargo_home: Some(PathBuf::from("/opt/cargo-home")),
        home: Some(PathBuf::from("/home/user")),
        homebrew_prefix: Some(PathBuf::from("/opt/homebrew")),
        dir_writable: writable,
    }
}

#[test]
fn install_method_detection_from_paths() {
    let cases = [
        (
            "/home/user/.local/bin/hespa",
            true,
            InstallMethod::Standalone,
        ),
        ("/usr/local/bin/hespa", false, InstallMethod::ReadOnly),
        ("/home/user/.cargo/bin/hespa", true, InstallMethod::Cargo),
        ("/opt/cargo-home/bin/hespa", true, InstallMethod::Cargo),
        (
            "/opt/homebrew/Cellar/hespa/0.4.0/bin/hespa",
            true,
            InstallMethod::Homebrew,
        ),
        (
            "/usr/local/Cellar/hespa/0.4.0/bin/hespa",
            false,
            InstallMethod::Homebrew,
        ),
        (
            "/home/linuxbrew/.linuxbrew/Cellar/hespa/0.4.0/bin/hespa",
            true,
            InstallMethod::Homebrew,
        ),
        ("/src/hespa/target/release/hespa", true, InstallMethod::Dev),
        ("/src/hespa/target/debug/hespa", true, InstallMethod::Dev),
        (
            "/src/hespa/target/aarch64-apple-darwin/dist/hespa",
            true,
            InstallMethod::Dev,
        ),
        (
            "/src/hespa/target/x86_64-unknown-linux-gnu/release/hespa",
            true,
            InstallMethod::Dev,
        ),
        (
            "/src/hespa/target/debug/deps/hespa-abc",
            true,
            InstallMethod::Dev,
        ),
        // A directory merely named `release` is not a cargo target dir.
        ("/opt/release/hespa", true, InstallMethod::Standalone),
    ];
    for (exe, writable, expected) in cases {
        assert_eq!(
            detect_install_method(&probe(exe, writable)),
            expected,
            "{exe}"
        );
    }
}

#[test]
fn manual_commands_per_install_method() {
    let exe = Path::new("/usr/local/bin/hespa");
    assert!(manual_command(InstallMethod::Standalone, "acme/hespa", exe).is_none());
    assert!(manual_command(InstallMethod::Dev, "acme/hespa", exe).is_none());
    assert_eq!(
        manual_command(InstallMethod::Cargo, "acme/hespa", exe).as_deref(),
        Some("cargo install --git https://github.com/acme/hespa --locked --force hespa-cli")
    );
    assert_eq!(
        manual_command(InstallMethod::Homebrew, "acme/hespa", exe).as_deref(),
        Some("brew upgrade hespa")
    );
    let ro = manual_command(InstallMethod::ReadOnly, "acme/hespa", exe).unwrap_or_default();
    assert!(ro.contains("raw.githubusercontent.com/acme/hespa/main/install.sh"));
    assert!(ro.contains("--dir '/usr/local/bin'"));
}

// ----------------------------------------------------------------------------
// Policy: config opt-out and env precedence
// ----------------------------------------------------------------------------

#[test]
fn policy_env_overrides_config_and_only_standalone_auto_applies() {
    let on = UpdateConfig::default();
    let standalone = InstallMethod::Standalone;
    assert_eq!(
        UpdatePolicy::resolve(&on, false, false, standalone),
        UpdatePolicy {
            check: true,
            auto: true
        }
    );
    // HESPA_DISABLE_AUTOUPDATE: check + notify only.
    assert_eq!(
        UpdatePolicy::resolve(&on, false, true, standalone),
        UpdatePolicy {
            check: true,
            auto: false
        }
    );
    // HESPA_DISABLE_UPDATE_CHECK: no network at all, even if config says auto.
    assert_eq!(
        UpdatePolicy::resolve(&on, true, false, standalone),
        UpdatePolicy {
            check: false,
            auto: false
        }
    );
    let no_check = UpdateConfig {
        check: false,
        ..UpdateConfig::default()
    };
    assert!(!UpdatePolicy::resolve(&no_check, false, false, standalone).check);
    let no_auto = UpdateConfig {
        auto: false,
        ..UpdateConfig::default()
    };
    assert_eq!(
        UpdatePolicy::resolve(&no_auto, false, false, standalone),
        UpdatePolicy {
            check: true,
            auto: false
        }
    );
    for method in [
        InstallMethod::Cargo,
        InstallMethod::Homebrew,
        InstallMethod::ReadOnly,
    ] {
        let p = UpdatePolicy::resolve(&on, false, false, method);
        assert!(p.check && !p.auto, "{method:?}");
    }
    assert_eq!(
        UpdatePolicy::resolve(&on, false, false, InstallMethod::Dev),
        UpdatePolicy {
            check: false,
            auto: false
        }
    );
    assert!(is_truthy("1") && is_truthy("yes") && is_truthy("TRUE"));
    assert!(!is_truthy("") && !is_truthy("0") && !is_truthy("false") && !is_truthy("off"));
}

#[test]
fn update_config_defaults_to_auto_on_and_parses_toml() {
    let cfg: hespa_proto::HespaConfig = toml::from_str("").unwrap_or_default();
    assert!(cfg.update.auto && cfg.update.check && cfg.update.repo.is_none());
    let cfg: hespa_proto::HespaConfig =
        toml::from_str("[update]\nauto = false\nrepo = \"fork/hespa\"\n").unwrap_or_default();
    assert!(!cfg.update.auto && cfg.update.check);
    assert_eq!(cfg.update.repo.as_deref(), Some("fork/hespa"));
}

#[test]
fn config_edit_preserves_other_content() {
    let raw = "# my settings\ntheme = \"light\" # keep me\n\n[tui]\nintro = false\n";
    let out = with_update_auto(raw, false).unwrap_or_default();
    assert!(out.contains("# my settings"));
    assert!(out.contains("theme = \"light\" # keep me"));
    assert!(out.contains("[tui]\nintro = false"));
    assert!(out.contains("[update]\nauto = false"));
    let again = with_update_auto(&out, true).unwrap_or_default();
    assert!(again.contains("auto = true"));
    assert!(!again.contains("auto = false"));
    let existing = "[update]\ncheck = true\nauto = true\n";
    let flipped = with_update_auto(existing, false).unwrap_or_default();
    assert!(flipped.contains("check = true"));
    assert!(flipped.contains("auto = false"));
    assert!(with_update_auto("update = 3\n", true).is_err());
    assert!(with_update_auto("not toml [", true).is_err());
}

// ----------------------------------------------------------------------------
// Signature, checksums, extraction
// ----------------------------------------------------------------------------

#[test]
fn signature_verification_accepts_valid_and_rejects_tampering() {
    assert!(verify_signature(FIXTURE_SUMS.as_bytes(), FIXTURE_SIG, FIXTURE_PUBKEY.trim()).is_ok());

    let tampered = FIXTURE_SUMS.replace('6', "7");
    assert!(matches!(
        verify_signature(tampered.as_bytes(), FIXTURE_SIG, FIXTURE_PUBKEY.trim()),
        Err(UpdateError::Signature(_))
    ));
    assert!(matches!(
        verify_signature(FIXTURE_SUMS.as_bytes(), FIXTURE_SIG, OTHER_PUBKEY),
        Err(UpdateError::Signature(_))
    ));
    assert!(matches!(
        verify_signature(FIXTURE_SUMS.as_bytes(), "garbage", FIXTURE_PUBKEY.trim()),
        Err(UpdateError::Signature(_))
    ));
}

#[test]
fn embedded_release_key_parses() {
    assert!(minisign_verify::PublicKey::from_base64(super::RELEASE_PUBLIC_KEY).is_ok());
}

#[test]
fn checksum_parsing_and_mismatch_rejection() {
    let sums = parse_checksums(FIXTURE_SUMS);
    assert_eq!(
        sums.get(FIXTURE_ARCHIVE_NAME),
        Some(&sha256_hex(FIXTURE_ARCHIVE))
    );
    assert!(verify_archive_checksum(FIXTURE_SUMS, FIXTURE_ARCHIVE_NAME, FIXTURE_ARCHIVE).is_ok());

    let mut corrupted = FIXTURE_ARCHIVE.to_vec();
    if let Some(last) = corrupted.last_mut() {
        *last ^= 0xff;
    }
    assert!(matches!(
        verify_archive_checksum(FIXTURE_SUMS, FIXTURE_ARCHIVE_NAME, &corrupted),
        Err(UpdateError::Checksum(_))
    ));
    assert!(matches!(
        verify_archive_checksum(FIXTURE_SUMS, "hespa-v9.9.9-other.tar.gz", FIXTURE_ARCHIVE),
        Err(UpdateError::Checksum(_))
    ));
    let star = parse_checksums(&format!(
        "{}  *name.tar.gz\n# comment\nshort  x\n",
        "a".repeat(64)
    ));
    assert_eq!(star.len(), 1);
    assert!(star.contains_key("name.tar.gz"));
}

fn build_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(enc);
    for (name, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        // Write raw names so traversal entries reach the extractor unchanged.
        let raw = header.as_old_mut();
        let bytes = name.as_bytes();
        raw.name[..bytes.len()].copy_from_slice(bytes);
        header.set_cksum();
        builder.append(&header, *data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

#[test]
fn extraction_writes_only_the_top_level_hespa_binary() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("staged").join("hespa-9.9.9");
    let archive = build_tar_gz(&[
        ("../evil", b"pwned"),
        ("sub/hespa", b"nested"),
        ("README.md", b"readme"),
        ("./hespa", b"the-binary"),
    ]);
    extract_hespa_binary(&archive, &dest, 1024).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"the-binary");
    assert!(!tmp.path().join("evil").exists());
    assert!(!tmp.path().join("staged").join("sub").exists());
    assert!(!tmp.path().join("staged").join("README.md").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    let missing = build_tar_gz(&[("README.md", b"readme"), ("bin/hespa", b"x")]);
    assert!(matches!(
        extract_hespa_binary(&missing, &tmp.path().join("other"), 1024),
        Err(UpdateError::Archive(_))
    ));
    let big = build_tar_gz(&[("hespa", &[0u8; 64])]);
    assert!(matches!(
        extract_hespa_binary(&big, &tmp.path().join("big"), 16),
        Err(UpdateError::TooLarge { .. })
    ));
    assert!(extract_hespa_binary(b"not a tarball", &tmp.path().join("x"), 16).is_err());

    // The real fixture (`./README.md`, `./hespa`) extracts too.
    extract_hespa_binary(FIXTURE_ARCHIVE, &tmp.path().join("fixture"), 1024).unwrap();
}

#[test]
fn version_output_matching() {
    assert!(version_output_matches("hespa 1.2.3\n", "1.2.3"));
    assert!(version_output_matches("hespa v1.2.3", "1.2.3"));
    assert!(!version_output_matches("hespa 1.2.30", "1.2.3"));
    assert!(!version_output_matches("", "1.2.3"));
}

// ----------------------------------------------------------------------------
// Binary swap & startup rollback guard
// ----------------------------------------------------------------------------

fn pending(to: &str, attempts: u32) -> PersistedState {
    PersistedState {
        pending_verification: Some(PendingVerification {
            from_version: "0.4.0".to_owned(),
            to_version: to.to_owned(),
            boot_attempts: attempts,
            release_notes: None,
            release_url: None,
        }),
        ..PersistedState::default()
    }
}

#[test]
fn boot_decision_is_a_pure_function_of_state() {
    assert_eq!(
        decide_boot(&PersistedState::default(), "0.5.0"),
        BootDecision::Normal
    );
    assert_eq!(
        decide_boot(&pending("0.5.0", 0), "0.5.0"),
        BootDecision::Verifying { attempt: 1 }
    );
    assert_eq!(
        decide_boot(&pending("v0.5.0", 2), "0.5.0"),
        BootDecision::Verifying { attempt: 3 }
    );
    assert_eq!(
        decide_boot(&pending("0.5.0", MAX_BOOT_ATTEMPTS), "0.5.0"),
        BootDecision::Rollback
    );
    assert_eq!(
        decide_boot(&pending("0.5.0", 1), "0.4.0"),
        BootDecision::Stale
    );
}

#[test]
fn install_and_swap_keep_previous_binary() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("hespa");
    let new = tmp.path().join("new-hespa");
    std::fs::write(&exe, b"old").unwrap();
    std::fs::write(&new, b"new").unwrap();

    install_binary(&exe, &new).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"new");
    assert_eq!(std::fs::read(prev_path(&exe)).unwrap(), b"old");
    assert_eq!(prev_path(&exe), tmp.path().join("hespa.prev"));

    swap_with_prev(&exe).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
    assert_eq!(std::fs::read(prev_path(&exe)).unwrap(), b"new");

    let lone = tmp.path().join("lonely");
    std::fs::write(&lone, b"x").unwrap();
    assert!(swap_with_prev(&lone).is_err());
}

#[test]
fn startup_guard_counts_boots_then_rolls_back() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let exe = tmp.path().join("hespa");
    std::fs::write(&exe, b"new").unwrap();
    std::fs::write(prev_path(&exe), b"old").unwrap();
    state::save(&data, &pending("0.5.0", 0)).unwrap();

    for expected in 1..=MAX_BOOT_ATTEMPTS {
        assert_eq!(startup_guard(&data, &exe, "0.5.0"), StartupAction::Continue);
        let st = state::load(&data);
        assert_eq!(
            st.pending_verification.map(|p| p.boot_attempts),
            Some(expected)
        );
    }
    assert_eq!(
        startup_guard(&data, &exe, "0.5.0"),
        StartupAction::ExecRolledBack { exe: exe.clone() }
    );
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
    let st = state::load(&data);
    assert!(st.pending_verification.is_none());
    assert_eq!(st.skipped_version.as_deref(), Some("0.5.0"));
    assert!(st.last_error.unwrap_or_default().contains("rolled back"));

    // Stale pending state (old binary still running) is cleared without swapping.
    state::save(&data, &pending("0.6.0", 0)).unwrap();
    assert_eq!(startup_guard(&data, &exe, "0.4.0"), StartupAction::Continue);
    assert!(state::load(&data).pending_verification.is_none());
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
}

// ----------------------------------------------------------------------------
// Updater flow against fixtures
// ----------------------------------------------------------------------------

#[derive(Debug, Default)]
struct FixtureSource {
    release: Mutex<Option<ReleaseInfo>>,
    files: Mutex<HashMap<String, Vec<u8>>>,
    downloads: Mutex<Vec<String>>,
}

impl FixtureSource {
    fn signed(tag: &str) -> Arc<Self> {
        let src = Self::default();
        let base = "https://fixtures.invalid";
        let mut rel = release(tag);
        for (name, bytes) in [
            (FIXTURE_ARCHIVE_NAME, FIXTURE_ARCHIVE.to_vec()),
            ("SHA256SUMS.txt", FIXTURE_SUMS.as_bytes().to_vec()),
            ("SHA256SUMS.txt.minisig", FIXTURE_SIG.as_bytes().to_vec()),
        ] {
            let url = format!("{base}/{name}");
            rel.assets.push(ReleaseAsset {
                name: name.to_owned(),
                browser_download_url: url.clone(),
                size: bytes.len() as u64,
            });
            src.files.lock().unwrap().insert(url, bytes);
        }
        *src.release.lock().unwrap() = Some(rel);
        Arc::new(src)
    }

    fn edit(&self, f: impl FnOnce(&mut ReleaseInfo, &mut HashMap<String, Vec<u8>>)) {
        let mut rel = self.release.lock().unwrap();
        let mut files = self.files.lock().unwrap();
        if let Some(r) = rel.as_mut() {
            f(r, &mut files);
        }
    }
}

#[async_trait]
impl ReleaseSource for FixtureSource {
    async fn latest(&self, _etag: Option<&str>) -> Result<LatestRelease, UpdateError> {
        Ok(match self.release.lock().unwrap().clone() {
            Some(r) => LatestRelease::Fresh {
                release: Box::new(r),
                etag: Some("\"fixture\"".to_owned()),
            },
            None => LatestRelease::NoRelease,
        })
    }

    async fn download(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, UpdateError> {
        self.downloads.lock().unwrap().push(url.to_owned());
        let data = self
            .files
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .ok_or_else(|| UpdateError::Http {
                status: 404,
                message: url.to_owned(),
            })?;
        if data.len() as u64 > max_bytes {
            return Err(UpdateError::TooLarge { limit: max_bytes });
        }
        Ok(data)
    }
}

#[derive(Debug, Default)]
struct FakeHost {
    busy: Mutex<Option<String>>,
    published: Mutex<Vec<UpdateStatus>>,
    backups: Mutex<Vec<PathBuf>>,
    notifications: Mutex<Vec<String>>,
    fail_backup: Mutex<bool>,
}

impl FakeHost {
    fn phases(&self) -> Vec<UpdatePhase> {
        self.published
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.phase)
            .collect()
    }
    fn last(&self) -> UpdateStatus {
        self.published
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }
}

#[async_trait]
impl UpdateHost for FakeHost {
    async fn busy_reason(&self) -> Option<String> {
        self.busy.lock().unwrap().clone()
    }
    async fn pre_update_backup(&self, dir: PathBuf) -> Result<(), String> {
        if *self.fail_backup.lock().unwrap() {
            return Err("disk full".to_owned());
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        self.backups.lock().unwrap().push(dir);
        Ok(())
    }
    fn publish(&self, status: UpdateStatus) {
        self.published.lock().unwrap().push(status);
    }
    fn notify(&self, title: &str, body: &str) {
        self.notifications
            .lock()
            .unwrap()
            .push(format!("{title}: {body}"));
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    exe: PathBuf,
    config: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("hespa");
        std::fs::write(&exe, b"#!/bin/sh\necho \"hespa 0.4.0\"\n").unwrap();
        let config = tmp.path().join("config.toml");
        std::fs::write(&config, "theme = \"light\"\n").unwrap();
        Self {
            _tmp: tmp,
            data,
            exe,
            config,
        }
    }

    fn opts(&self, method: InstallMethod, version: &str) -> UpdaterOptions {
        UpdaterOptions {
            data_dir: self.data.clone(),
            config_path: Some(self.config.clone()),
            config: UpdateConfig::default(),
            env_disable_check: false,
            env_disable_auto: false,
            exe: self.exe.clone(),
            install_method: method,
            repo: "acme/hespa".to_owned(),
            api_base: "https://api.invalid".to_owned(),
            target: "test-target".to_owned(),
            public_key: FIXTURE_PUBKEY.trim().to_owned(),
            current_version: version.to_owned(),
            first_check_delay: Duration::from_secs(3600),
            check_interval: Duration::from_secs(3600),
            idle_recheck: Duration::from_millis(20),
            max_archive_bytes: 1024 * 1024,
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn auto_update_flow_check_download_verify_wait_for_idle_apply() {
    let h = Harness::new();
    let source = FixtureSource::signed("v9.9.9");
    let host = Arc::new(FakeHost::default());
    *host.busy.lock().unwrap() = Some("a session is running a turn".to_owned());
    let (mut updater, restart) = Updater::new(
        h.opts(InstallMethod::Standalone, "0.4.0"),
        source.clone(),
        host.clone(),
    );

    updater.handle(UpdateCommand::Check).await;
    let phases = host.phases();
    assert_eq!(
        phases,
        vec![
            UpdatePhase::Checking,
            UpdatePhase::Available,
            UpdatePhase::Downloading,
            UpdatePhase::Ready,
            UpdatePhase::WaitingForIdle,
        ]
    );
    let status = host.last();
    assert_eq!(status.latest_version.as_deref(), Some("9.9.9"));
    assert!(status.can_self_update && status.auto_update);
    assert!(status.release_notes.unwrap_or_default().contains("Shiny"));
    assert!(status.last_checked_at.is_some());
    assert!(restart.borrow().is_none());
    // Signature + sums are fetched before the archive.
    let downloads = source.downloads.lock().unwrap().clone();
    assert!(downloads[0].ends_with(".minisig"));
    assert!(downloads[2].ends_with(".tar.gz"));

    // Becoming idle lets the next recheck apply the update.
    *host.busy.lock().unwrap() = None;
    assert!(updater.try_apply().await);
    assert_eq!(host.last().phase, UpdatePhase::Applying);
    assert_eq!(restart.borrow().clone(), Some(h.exe.clone()));
    assert_eq!(
        std::fs::read_to_string(&h.exe).unwrap(),
        "#!/bin/sh\necho \"hespa 9.9.9\"\n"
    );
    assert!(
        std::fs::read_to_string(prev_path(&h.exe))
            .unwrap()
            .contains("0.4.0")
    );
    let backups = host.backups.lock().unwrap().clone();
    assert_eq!(
        backups,
        vec![h.data.join("backups").join("pre-update-v9.9.9")]
    );
    let st = state::load(&h.data);
    let pending = st.pending_verification.clone().unwrap();
    assert_eq!(
        (pending.from_version.as_str(), pending.to_version.as_str()),
        ("0.4.0", "9.9.9")
    );
    assert!(st.staged.is_none());

    // The restarted binary reports healthy: "what's new" is set, then acknowledged.
    assert_eq!(
        startup_guard(&h.data, &h.exe, "9.9.9"),
        StartupAction::Continue
    );
    let host2 = Arc::new(FakeHost::default());
    let (mut restarted, _rx) = Updater::new(
        h.opts(InstallMethod::Standalone, "9.9.9"),
        source.clone(),
        host2.clone(),
    );
    restarted.handle(UpdateCommand::MarkHealthy).await;
    let applied = host2.last().just_updated.unwrap();
    assert_eq!(
        (applied.from_version.as_str(), applied.to_version.as_str()),
        ("0.4.0", "9.9.9")
    );
    assert!(applied.release_notes.unwrap_or_default().contains("Shiny"));
    assert_eq!(host2.notifications.lock().unwrap().len(), 1);
    assert!(state::load(&h.data).pending_verification.is_none());

    restarted.handle(UpdateCommand::AckNotes).await;
    assert!(host2.last().just_updated.is_none());
    assert!(state::load(&h.data).just_updated.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn unsigned_release_is_never_installed() {
    let h = Harness::new();
    let source = FixtureSource::signed("v9.9.9");
    source.edit(|rel, _| rel.assets.retain(|a| !a.name.ends_with(".minisig")));
    let host = Arc::new(FakeHost::default());
    let (mut updater, restart) = Updater::new(
        h.opts(InstallMethod::Standalone, "0.4.0"),
        source,
        host.clone(),
    );

    updater.handle(UpdateCommand::Check).await;
    let status = host.last();
    assert_eq!(status.phase, UpdatePhase::Error);
    assert!(status.error.unwrap_or_default().contains("not signed"));
    assert!(state::load(&h.data).staged.is_none());
    assert!(!updater.try_apply().await);
    assert!(restart.borrow().is_none());
    assert!(std::fs::read_to_string(&h.exe).unwrap().contains("0.4.0"));
}

#[cfg(unix)]
#[tokio::test]
async fn bad_signature_or_checksum_mismatch_is_rejected() {
    // Signature by a different key.
    let h = Harness::new();
    let mut opts = h.opts(InstallMethod::Standalone, "0.4.0");
    opts.public_key = OTHER_PUBKEY.to_owned();
    let host = Arc::new(FakeHost::default());
    let (mut updater, _rx) = Updater::new(opts, FixtureSource::signed("v9.9.9"), host.clone());
    updater.handle(UpdateCommand::Check).await;
    assert_eq!(host.last().phase, UpdatePhase::Error);
    assert!(host.last().error.unwrap_or_default().contains("signature"));

    // Correctly signed sums, but the archive bytes were swapped.
    let h = Harness::new();
    let source = FixtureSource::signed("v9.9.9");
    source.edit(|_, files| {
        for (url, bytes) in files.iter_mut() {
            if url.ends_with(".tar.gz") {
                bytes.push(0);
            }
        }
    });
    let host = Arc::new(FakeHost::default());
    let (mut updater, restart) = Updater::new(
        h.opts(InstallMethod::Standalone, "0.4.0"),
        source,
        host.clone(),
    );
    updater.handle(UpdateCommand::Check).await;
    assert_eq!(host.last().phase, UpdatePhase::Error);
    assert!(host.last().error.unwrap_or_default().contains("checksum"));
    assert!(restart.borrow().is_none());
    assert!(!h.data.join("update/staged/hespa-9.9.9").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn archive_not_listed_in_signed_sums_is_rejected() {
    let h = Harness::new();
    // Release v9.9.10 ships an archive the signed manifest does not list.
    let source = FixtureSource::signed("v9.9.10");
    source.edit(|rel, _| {
        for a in &mut rel.assets {
            if a.name == FIXTURE_ARCHIVE_NAME {
                a.name = "hespa-v9.9.10-test-target.tar.gz".to_owned();
            }
        }
    });
    let host = Arc::new(FakeHost::default());
    let (mut updater, _rx) = Updater::new(
        h.opts(InstallMethod::Standalone, "0.4.0"),
        source,
        host.clone(),
    );
    updater.handle(UpdateCommand::Check).await;
    assert_eq!(host.last().phase, UpdatePhase::Error);
    assert!(host.last().error.unwrap_or_default().contains("not listed"));
    assert!(std::fs::read_to_string(&h.exe).unwrap().contains("0.4.0"));
}

#[cfg(unix)]
#[tokio::test]
async fn sibling_target_archives_are_never_downloaded() {
    // A musl build next to the running target's archive (cf. x86_64-unknown-linux-gnu
    // and x86_64-unknown-linux-musl): only the exact target name is fetched.
    let h = Harness::new();
    let source = FixtureSource::signed("v9.9.9");
    let decoy = "hespa-v9.9.9-test-target-musl.tar.gz";
    let decoy_url = format!("https://fixtures.invalid/{decoy}");
    source.edit(|rel, files| {
        rel.assets.insert(
            0,
            ReleaseAsset {
                name: decoy.to_owned(),
                browser_download_url: decoy_url.clone(),
                size: 3,
            },
        );
        files.insert(decoy_url.clone(), b"bad".to_vec());
    });
    let host = Arc::new(FakeHost::default());
    let (mut updater, _rx) = Updater::new(
        h.opts(InstallMethod::Standalone, "0.4.0"),
        source.clone(),
        host.clone(),
    );
    updater.handle(UpdateCommand::Check).await;
    let downloads = source.downloads.lock().unwrap().clone();
    assert!(!downloads.contains(&decoy_url), "{downloads:?}");
    assert!(
        downloads.iter().any(|u| u.ends_with(FIXTURE_ARCHIVE_NAME)),
        "{downloads:?}"
    );
    assert_ne!(host.last().phase, UpdatePhase::Error, "{:?}", host.last());
}

#[cfg(unix)]
#[tokio::test]
async fn self_check_requires_the_expected_version() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("hespa");
    std::fs::write(&bin, "#!/bin/sh\necho \"hespa 1.0.0\"\n").unwrap();
    super::verify::set_executable(&bin).unwrap();
    assert!(super::service::self_check(&bin, "1.0.0").await.is_ok());
    assert!(matches!(
        super::service::self_check(&bin, "2.0.0").await,
        Err(UpdateError::SelfCheck(_))
    ));
    assert!(
        super::service::self_check(&tmp.path().join("missing"), "1.0.0")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn non_standalone_installs_only_report_with_manual_command() {
    let h = Harness::new();
    let source = FixtureSource::signed("v9.9.9");
    let host = Arc::new(FakeHost::default());
    let (mut updater, restart) = Updater::new(
        h.opts(InstallMethod::Cargo, "0.4.0"),
        source.clone(),
        host.clone(),
    );
    updater.handle(UpdateCommand::Check).await;
    let status = host.last();
    assert_eq!(status.phase, UpdatePhase::Available);
    assert!(!status.can_self_update);
    assert!(
        status
            .manual_command
            .unwrap_or_default()
            .starts_with("cargo install")
    );
    assert!(source.downloads.lock().unwrap().is_empty());

    updater.handle(UpdateCommand::Apply).await;
    assert!(
        host.last()
            .error
            .unwrap_or_default()
            .contains("cargo install")
    );
    assert!(restart.borrow().is_none());
    assert!(source.downloads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn disabled_checks_never_touch_the_network() {
    let h = Harness::new();
    let source = FixtureSource::signed("v9.9.9");
    let host = Arc::new(FakeHost::default());
    let mut opts = h.opts(InstallMethod::Standalone, "0.4.0");
    opts.env_disable_check = true;
    let (mut updater, _rx) = Updater::new(opts, source.clone(), host.clone());
    assert_eq!(updater.status().phase, UpdatePhase::Disabled);
    updater.handle(UpdateCommand::Check).await;
    updater.handle(UpdateCommand::Apply).await;
    assert_eq!(host.last().phase, UpdatePhase::Disabled);
    assert!(
        host.last()
            .error
            .unwrap_or_default()
            .contains("HESPA_DISABLE_UPDATE_CHECK")
    );
    assert!(source.downloads.lock().unwrap().is_empty());

    let h = Harness::new();
    let host = Arc::new(FakeHost::default());
    let (updater, _rx) = Updater::new(h.opts(InstallMethod::Dev, "0.4.0"), source, host);
    assert_eq!(updater.status().phase, UpdatePhase::Disabled);
}

#[cfg(unix)]
#[tokio::test]
async fn auto_off_checks_and_notifies_until_apply_is_requested() {
    let h = Harness::new();
    let source = FixtureSource::signed("v9.9.9");
    let host = Arc::new(FakeHost::default());
    let mut opts = h.opts(InstallMethod::Standalone, "0.4.0");
    opts.env_disable_auto = true;
    let (mut updater, restart) = Updater::new(opts, source.clone(), host.clone());
    updater.handle(UpdateCommand::Check).await;
    assert_eq!(host.last().phase, UpdatePhase::Available);
    assert!(!host.last().auto_update);
    assert!(source.downloads.lock().unwrap().is_empty());

    // An explicit apply downloads, verifies, and applies (host is idle).
    updater.handle(UpdateCommand::Apply).await;
    assert_eq!(host.last().phase, UpdatePhase::Applying);
    assert!(restart.borrow().is_some());
}

#[tokio::test]
async fn set_auto_persists_into_config_without_clobbering() {
    let h = Harness::new();
    let host = Arc::new(FakeHost::default());
    let (mut updater, _rx) = Updater::new(
        h.opts(InstallMethod::Cargo, "0.4.0"),
        FixtureSource::signed("v0.4.0"),
        host.clone(),
    );
    updater.handle(UpdateCommand::SetAuto(false)).await;
    let raw = std::fs::read_to_string(&h.config).unwrap();
    assert!(raw.contains("theme = \"light\""));
    assert!(raw.contains("[update]\nauto = false"));
    assert!(!host.last().auto_update);
    updater.handle(UpdateCommand::SetAuto(true)).await;
    assert!(host.last().auto_update);
    assert!(
        std::fs::read_to_string(&h.config)
            .unwrap()
            .contains("auto = true")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn failed_backup_aborts_apply() {
    let h = Harness::new();
    let host = Arc::new(FakeHost::default());
    *host.fail_backup.lock().unwrap() = true;
    let (mut updater, restart) = Updater::new(
        h.opts(InstallMethod::Standalone, "0.4.0"),
        FixtureSource::signed("v9.9.9"),
        host.clone(),
    );
    updater.handle(UpdateCommand::Check).await;
    assert_eq!(host.last().phase, UpdatePhase::Error);
    assert!(host.last().error.unwrap_or_default().contains("backup"));
    assert!(restart.borrow().is_none());
    assert!(std::fs::read_to_string(&h.exe).unwrap().contains("0.4.0"));
}

#[tokio::test]
async fn up_to_date_and_skipped_versions() {
    let h = Harness::new();
    let host = Arc::new(FakeHost::default());
    let (mut updater, _rx) = Updater::new(
        h.opts(InstallMethod::Standalone, "9.9.9"),
        FixtureSource::signed("v9.9.9"),
        host.clone(),
    );
    updater.handle(UpdateCommand::Check).await;
    assert_eq!(host.last().phase, UpdatePhase::UpToDate);

    // A version that previously failed to boot is reported but not auto-installed.
    let h = Harness::new();
    state::save(
        &h.data,
        &PersistedState {
            skipped_version: Some("9.9.9".to_owned()),
            ..PersistedState::default()
        },
    )
    .unwrap();
    let source = FixtureSource::signed("v9.9.9");
    let host = Arc::new(FakeHost::default());
    let (mut updater, _rx) = Updater::new(
        h.opts(InstallMethod::Standalone, "0.4.0"),
        source.clone(),
        host.clone(),
    );
    updater.handle(UpdateCommand::Check).await;
    assert_eq!(host.last().phase, UpdatePhase::Available);
    assert!(source.downloads.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn spawned_loop_applies_once_idle_and_signals_restart() {
    let h = Harness::new();
    let host = Arc::new(FakeHost::default());
    *host.busy.lock().unwrap() = Some("busy".to_owned());
    let (updater, restart) = Updater::new(
        h.opts(InstallMethod::Standalone, "0.4.0"),
        FixtureSource::signed("v9.9.9"),
        host.clone(),
    );
    let mut handle = updater.spawn(restart);
    handle.commands.send(UpdateCommand::Check).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while host.last().phase != UpdatePhase::WaitingForIdle {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    *host.busy.lock().unwrap() = None;
    tokio::time::timeout(Duration::from_secs(5), handle.restart.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(handle.restart.borrow().clone(), Some(h.exe.clone()));
}

// ----------------------------------------------------------------------------
// GitHub source against a loopback server
// ----------------------------------------------------------------------------

#[tokio::test]
async fn github_source_honors_etag_and_size_limits() {
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::IntoResponse;
    use axum::routing::get;

    let seen_agents = Arc::new(Mutex::new(Vec::<String>::new()));
    let agents = seen_agents.clone();
    let app = Router::new()
        .route(
            "/repos/acme/hespa/releases/latest",
            get(move |headers: HeaderMap| {
                let agents = agents.clone();
                async move {
                    if let Some(ua) = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()) {
                        agents.lock().unwrap().push(ua.to_owned());
                    }
                    assert!(headers.get(header::AUTHORIZATION).is_none());
                    if headers
                        .get(header::IF_NONE_MATCH)
                        .is_some_and(|v| v == "\"v1\"")
                    {
                        return StatusCode::NOT_MODIFIED.into_response();
                    }
                    (
                        [(header::ETAG, "\"v1\"")],
                        r#"{"tag_name":"v9.9.9","body":"notes","html_url":"https://x.invalid","draft":false,"prerelease":false,"assets":[{"name":"a","browser_download_url":"https://x.invalid/a","size":3}]}"#,
                    )
                        .into_response()
                }
            }),
        )
        .route("/repos/acme/empty/releases/latest", get(|| async { StatusCode::NOT_FOUND }))
        .route("/repos/acme/limited/releases/latest", get(|| async { StatusCode::FORBIDDEN }))
        .route("/blob", get(|| async { vec![7u8; 4096] }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    let src = super::GithubSource::with_api_base("acme/hespa", &base);
    let LatestRelease::Fresh { release, etag } = src.latest(None).await.unwrap() else {
        panic!("expected a fresh release");
    };
    assert_eq!(release.tag_name, "v9.9.9");
    assert_eq!(release.assets.len(), 1);
    assert_eq!(etag.as_deref(), Some("\"v1\""));
    assert_eq!(
        src.latest(Some("\"v1\"")).await.unwrap(),
        LatestRelease::NotModified
    );
    assert!(
        seen_agents
            .lock()
            .unwrap()
            .iter()
            .all(|ua| ua.starts_with("hespa-updater/"))
    );

    let empty = super::GithubSource::with_api_base("acme/empty", &base);
    assert_eq!(empty.latest(None).await.unwrap(), LatestRelease::NoRelease);
    let limited = super::GithubSource::with_api_base("acme/limited", &base);
    assert!(matches!(
        limited.latest(None).await,
        Err(UpdateError::Http { status: 403, .. })
    ));

    let blob = format!("{base}/blob");
    assert_eq!(src.download(&blob, 8192).await.unwrap().len(), 4096);
    assert!(matches!(
        src.download(&blob, 100).await,
        Err(UpdateError::TooLarge { .. })
    ));
}

// ----------------------------------------------------------------------------
// WebSocket wiring and daemon idle gating
// ----------------------------------------------------------------------------

#[tokio::test]
async fn websocket_sends_status_after_hello_and_routes_update_frames() {
    use futures_util::{SinkExt, StreamExt};
    use hespa_engine::replay::ReplayEngineFactory;
    use hespa_proto::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::db::Store::open(tmp.path()).unwrap());
    let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
    let mgr = crate::manager::SessionManager::new(store, engine, None, "test".to_owned());
    assert!(mgr.busy_reason().await.is_none());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = crate::server::build_router(Arc::clone(&mgr));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .unwrap();

    async fn send(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        frame: &ClientFrame,
    ) {
        let text = serde_json::to_string(frame).unwrap();
        ws.send(Message::Text(text.into())).await.unwrap();
    }
    async fn next(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> ServerFrame {
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let Message::Text(txt) = msg {
                return serde_json::from_str(txt.as_str()).unwrap();
            }
        }
    }

    send(
        &mut ws,
        &ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "update-test".to_owned(),
            client_version: "0.0.0".to_owned(),
            features: vec![hespa_proto::FEATURE_UPDATE_STATUS.to_owned()],
        },
    )
    .await;
    assert!(matches!(next(&mut ws).await, ServerFrame::HelloAck { .. }));
    let ServerFrame::UpdateStatus { status } = next(&mut ws).await else {
        panic!("expected update_status right after hello_ack");
    };
    assert_eq!(status.current_version, super::CURRENT_VERSION);
    assert_eq!(status.phase, UpdatePhase::Disabled);

    // Without an attached updater the daemon answers with its current status.
    send(&mut ws, &ClientFrame::CheckForUpdate).await;
    assert!(matches!(
        next(&mut ws).await,
        ServerFrame::UpdateStatus { .. }
    ));

    // With an updater attached, requests are routed to it and broadcast back.
    let h = Harness::new();
    let mut opts = h.opts(InstallMethod::Cargo, "0.4.0");
    opts.config_path = None;
    let _handle = mgr.start_updater(opts, FixtureSource::signed("v9.9.9"));
    send(&mut ws, &ClientFrame::CheckForUpdate).await;
    let available = loop {
        if let ServerFrame::UpdateStatus { status } = next(&mut ws).await
            && status.phase == UpdatePhase::Available
        {
            break status;
        }
    };
    assert_eq!(available.latest_version.as_deref(), Some("9.9.9"));
    assert_eq!(available.install_method, InstallMethod::Cargo);
    assert_eq!(mgr.update_status().phase, UpdatePhase::Available);

    send(&mut ws, &ClientFrame::SetAutoUpdate { enabled: false }).await;
    loop {
        if let ServerFrame::UpdateStatus { status } = next(&mut ws).await
            && !status.auto_update
        {
            break;
        }
    }

    // A legacy client (no `features`) never receives update_status pushes.
    let (mut legacy, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .unwrap();
    legacy
        .send(Message::Text(
            r#"{"type":"hello","protocol_version":5,"client_name":"old-cli","client_version":"0.4.0"}"#
                .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next(&mut legacy).await,
        ServerFrame::HelloAck { .. }
    ));
    send(&mut legacy, &ClientFrame::Ping).await;
    assert!(matches!(next(&mut legacy).await, ServerFrame::Pong));
    // Trigger another broadcast from the modern client.
    send(&mut ws, &ClientFrame::SetAutoUpdate { enabled: true }).await;
    loop {
        if let ServerFrame::UpdateStatus { status } = next(&mut ws).await
            && status.auto_update
        {
            break;
        }
    }
    send(&mut legacy, &ClientFrame::Ping).await;
    assert!(matches!(next(&mut legacy).await, ServerFrame::Pong));
}

#[test]
fn api_base_override_precedence_and_url_policy() {
    use super::release::{GITHUB_API_BASE, check_url_allowed, resolve_api_base};
    assert_eq!(resolve_api_base(None, None), GITHUB_API_BASE);
    assert_eq!(
        resolve_api_base(None, Some("https://mirror.example/api/")),
        "https://mirror.example/api"
    );
    assert_eq!(
        resolve_api_base(
            Some("http://127.0.0.1:9000"),
            Some("https://mirror.example")
        ),
        "http://127.0.0.1:9000"
    );
    assert_eq!(resolve_api_base(Some("  "), None), GITHUB_API_BASE);

    for ok in [
        "https://api.github.com/repos/a/b/releases/latest",
        "http://127.0.0.1:9000/x",
        "http://localhost/x",
        "http://[::1]:8080/x",
    ] {
        assert!(check_url_allowed(ok).is_ok(), "{ok}");
    }
    for bad in [
        "http://example.com/x",
        "http://10.0.0.1/x",
        "http://127.0.0.1.example.com/x",
        "ftp://127.0.0.1/x",
        "file:///etc/passwd",
        "not a url",
    ] {
        assert!(check_url_allowed(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn github_source_refuses_cleartext_remote_urls() {
    let src = super::GithubSource::with_api_base("acme/hespa", "http://example.com");
    assert!(matches!(
        src.latest(None).await,
        Err(UpdateError::Metadata(_))
    ));
    let src = super::GithubSource::new("acme/hespa");
    assert!(matches!(
        src.download("http://example.com/hespa.tar.gz", 10).await,
        Err(UpdateError::Metadata(_))
    ));
}
