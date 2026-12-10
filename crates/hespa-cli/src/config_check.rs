//! `hespa config validate` and `hespa config schema`.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::Subcommand;
use hespa_daemon::config_validate::{
    check_config_file, check_repo_manifest_file, config_schema_json, repo_manifest_schema_json,
};
use hespa_proto::{CONFIG_VERSION, ConfigIssue};

#[derive(Debug, Clone, Subcommand)]
pub enum ConfigAction {
    /// Check `config.toml` (and the repository's `.hespa.toml`) strictly: unknown keys,
    /// wrong types and a too-new `config_version` are errors (exit code 1).
    Validate {
        /// Repository whose `.hespa.toml` to check (default: the current directory or the
        /// nearest parent with a `.hespa.toml` or `.git`).
        #[arg(long, value_name = "DIR")]
        repo: Option<PathBuf>,
    },
    /// Print the JSON Schema of `config.toml` (or `.hespa.toml` with `--repo`) for editor
    /// completion; the committed copies live in `docs/`.
    Schema {
        /// Print the schema of a repository's `.hespa.toml` instead.
        #[arg(long)]
        repo: bool,
    },
}

/// Runs a `hespa config <action>`; returns the process exit code.
pub fn run_config_action(action: &ConfigAction, config_path: &Path, json: bool) -> Result<i32> {
    match action {
        ConfigAction::Schema { repo } => {
            print!(
                "{}",
                if *repo {
                    repo_manifest_schema_json()
                } else {
                    config_schema_json()
                }
            );
            Ok(0)
        }
        ConfigAction::Validate { repo } => {
            let repo_dir = match repo {
                Some(dir) => {
                    if !dir.is_dir() {
                        bail!("{} is not a directory", dir.display());
                    }
                    Some(dir.clone())
                }
                None => std::env::current_dir()
                    .ok()
                    .and_then(|cwd| find_repo_root(&cwd)),
            };
            let report = validate(config_path, repo_dir.as_deref());
            if json {
                println!("{}", serde_json::to_string_pretty(&report.to_json())?);
            } else {
                print!("{}", report.render());
            }
            Ok(i32::from(!report.issues.is_empty()))
        }
    }
}

/// Outcome of checking every configuration file.
#[derive(Debug, Default)]
pub struct ValidateReport {
    pub checked: Vec<String>,
    pub issues: Vec<ConfigIssue>,
    /// Valid settings that loosen the handling of external content, and deprecated keys
    /// (never an error).
    pub warnings: Vec<String>,
}

impl ValidateReport {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "ok": self.issues.is_empty(),
            "config_version": CONFIG_VERSION,
            "checked": self.checked,
            "issues": self.issues,
            "warnings": self.warnings,
        })
    }

    /// Human-readable report (one line per issue, then a summary).
    pub fn render(&self) -> String {
        let mut out = String::new();
        for issue in &self.issues {
            out.push_str(&format!("error: {}\n", issue.display_line()));
        }
        for warning in &self.warnings {
            out.push_str(&format!("warning: {warning}\n"));
        }
        if self.issues.is_empty() {
            out.push_str(&format!("ok: {}\n", self.checked.join(", ")));
        } else {
            out.push_str(&format!(
                "{} problem{} in {}\n",
                self.issues.len(),
                if self.issues.len() == 1 { "" } else { "s" },
                self.checked.join(", ")
            ));
        }
        out
    }
}

/// Checks `config.toml` and, if present, `<repo_dir>/.hespa.toml`.
pub fn validate(config_path: &Path, repo_dir: Option<&Path>) -> ValidateReport {
    let mut report = ValidateReport::default();
    report.checked.push(config_path.display().to_string());
    match check_config_file(config_path) {
        Ok(checked) => {
            report.warnings = hespa_daemon::config_validate::trust_warnings(&checked.value);
            report
                .warnings
                .extend(hespa_daemon::config_validate::deprecation_warnings(
                    &checked.value,
                ));
            report.issues.extend(checked.issues);
        }
        Err(issue) => report.issues.push(issue),
    }
    if let Some(dir) = repo_dir {
        match check_repo_manifest_file(dir) {
            Ok(Some(checked)) => {
                report
                    .checked
                    .push(dir.join(".hespa.toml").display().to_string());
                report.issues.extend(checked.issues);
            }
            Ok(None) => {}
            Err(issue) => {
                report.checked.push(issue.file.clone());
                report.issues.push(issue);
            }
        }
    }
    report
}

/// Nearest directory (starting at `start`) holding a `.hespa.toml` or `.git`.
fn find_repo_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join(".hespa.toml").is_file() || dir.join(".git").exists())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deprecated_quota_throttle_still_validates_with_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "theme = \"neutral\"\nquota_throttle_pct = 85.0\n").unwrap();
        let report = validate(&cfg, None);
        assert!(report.issues.is_empty(), "{:?}", report.issues);
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(report.warnings[0].contains("quota_throttle_pct is deprecated and ignored"));
        assert!(
            report.render().contains("warning: quota_throttle_pct"),
            "{}",
            report.render()
        );
    }

    #[test]
    fn validate_warns_about_trust_opt_ins_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(
            &cfg,
            "[webhooks]\ntrust_tools = true\n[watch]\ntrust_tools = true\n\
             [github]\ntrust_tools = false\n\
             [email]\nimap_host = \"imap.example.org\"\nsmtp_host = \"smtp.example.org\"\n\
             username = \"bot@example.org\"\npassword_env = \"P\"\ndefault_bot = \"a\"\n\
             trust_tools = true\nrequire_authentication = false\n",
        )
        .unwrap();
        let report = validate(&cfg, None);
        assert!(report.issues.is_empty(), "{:?}", report.issues);
        assert_eq!(report.warnings.len(), 4, "{:?}", report.warnings);
        let out = report.render();
        assert!(
            out.contains("warning: [webhooks] trust_tools = true"),
            "{out}"
        );
        assert!(out.contains("warning: [watch] trust_tools = true"), "{out}");
        assert!(
            out.contains("warning: [email] require_authentication = false"),
            "{out}"
        );
        assert!(out.ends_with(&format!("ok: {}\n", cfg.display())), "{out}");
        assert_eq!(report.to_json()["warnings"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn validate_reports_unknown_keys_in_both_files_and_passes_clean_ones() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "theme = \"neutral\"\n[remote]\nsession_dyas = 7\n").unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join(".hespa.toml"), "worktree_setpu = [\"make\"]\n").unwrap();

        let report = validate(&cfg, Some(&repo));
        assert_eq!(report.checked.len(), 2);
        let out = report.render();
        assert!(
            out.contains("config.toml:3:1: unknown key `remote.session_dyas`"),
            "{out}"
        );
        assert!(out.contains("did you mean `remote.session_days`?"), "{out}");
        assert!(
            out.contains(".hespa.toml:1:1: unknown key `worktree_setpu`"),
            "{out}"
        );
        assert!(out.contains("did you mean `worktree_setup`?"), "{out}");
        assert!(out.ends_with(&format!(
            "2 problems in {}, {}\n",
            cfg.display(),
            repo.join(".hespa.toml").display()
        )));

        std::fs::write(&cfg, "theme = \"neutral\"\n").unwrap();
        std::fs::remove_file(repo.join(".hespa.toml")).unwrap();
        let clean = validate(&cfg, Some(&repo));
        assert!(clean.issues.is_empty());
        assert_eq!(clean.render(), format!("ok: {}\n", cfg.display()));
        assert_eq!(clean.to_json()["ok"], serde_json::json!(true));
    }

    #[test]
    fn validate_reports_invalid_toml_and_tolerates_a_missing_config() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        assert!(validate(&cfg, None).issues.is_empty());
        std::fs::write(&cfg, "theme = \n").unwrap();
        let report = validate(&cfg, None);
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].kind, hespa_proto::ConfigIssueKind::Invalid);
        assert_eq!(report.issues[0].line, Some(1));
    }

    #[test]
    fn repo_root_is_the_nearest_dir_with_a_manifest_or_git() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        assert_eq!(find_repo_root(&nested).as_deref(), Some(dir.path()));
    }
}
