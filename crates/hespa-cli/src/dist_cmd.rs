//! `hespa completions` and `hespa man`: shell completion scripts and man pages
//! generated from the clap definitions. Neither reads the config, the data
//! directory or the daemon, so both run before any of them is touched.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Command, CommandFactory};
use clap_complete::Shell;

use crate::Cli;

const BIN_NAME: &str = "hespa";

/// Never bake the generating machine's environment (`[env: HESPA_URL=…]`) into
/// generated help, docs or man pages.
pub(crate) fn hide_env_values(cmd: Command) -> Command {
    cmd.mut_args(|arg| arg.hide_env_values(true))
        .mut_subcommands(hide_env_values)
}

fn built_command() -> Command {
    let mut cmd = hide_env_values(Cli::command())
        .bin_name(BIN_NAME)
        .disable_help_subcommand(true);
    cmd.build();
    cmd
}

/// Writes the completion script for `shell` to `out`.
pub(crate) fn write_completions(shell: Shell, out: &mut dyn Write) -> Result<()> {
    let mut cmd = built_command();
    // clap_complete panics on write errors (e.g. a closed pipe), so render into memory first.
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut cmd, BIN_NAME, &mut script);
    out.write_all(&script)
        .and_then(|()| out.flush())
        .context("writing completion script")
}

/// A reader that stops early (`hespa completions bash | head`) is not an error.
fn ignore_broken_pipe(result: Result<()>) -> Result<()> {
    match result {
        Err(err)
            if err
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        other => other,
    }
}

/// Renders the man page of `cmd` (section 1) to `out`.
fn render_man(cmd: &Command, out: &mut dyn Write) -> Result<()> {
    let title = cmd.get_display_name().unwrap_or(cmd.get_name()).to_owned();
    clap_mangen::Man::new(cmd.clone())
        .title(title)
        .render(out)
        .context("rendering man page")
}

/// `hespa` and every visible subcommand, depth first (`hespa`, `hespa-bot`, `hespa-bot-list`, …).
fn man_commands(cmd: &Command, out: &mut Vec<Command>) {
    out.push(cmd.clone());
    for sub in cmd.get_subcommands().filter(|sub| !sub.is_hide_set()) {
        man_commands(sub, out);
    }
}

/// Writes the top-level `hespa(1)` page to `out`.
pub(crate) fn write_main_man_page(out: &mut dyn Write) -> Result<()> {
    let mut page = Vec::new();
    render_man(&built_command(), &mut page)?;
    out.write_all(&page)
        .and_then(|()| out.flush())
        .context("writing man page")
}

/// Writes `hespa.1` and one `hespa-<subcommand>.1` page per subcommand into `dir`
/// (created when missing) and returns the written paths.
pub(crate) fn write_man_pages(dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut commands = Vec::new();
    man_commands(&built_command(), &mut commands);
    let mut written = Vec::with_capacity(commands.len());
    for cmd in &commands {
        let name = cmd.get_display_name().unwrap_or(cmd.get_name());
        let path = dir.join(format!("{name}.1"));
        let mut buf = Vec::new();
        render_man(cmd, &mut buf)?;
        std::fs::write(&path, buf).with_context(|| format!("writing {}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

/// `hespa completions <shell>`.
pub(crate) fn run_completions(shell: Shell) -> Result<()> {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    ignore_broken_pipe(write_completions(shell, &mut lock))
}

/// `hespa man [--out-dir DIR]`.
pub(crate) fn run_man(out_dir: Option<&Path>, json: bool) -> Result<()> {
    let Some(dir) = out_dir else {
        let stdout = std::io::stdout();
        let mut lock = stdout.lock();
        return ignore_broken_pipe(write_main_man_page(&mut lock));
    };
    let written = write_man_pages(dir)?;
    if json {
        let paths: Vec<String> = written
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        println!("{}", serde_json::json!({ "dir": dir, "pages": paths }));
    } else {
        println!("Wrote {} man pages to {}", written.len(), dir.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn completion(shell: Shell) -> String {
        let mut buf = Vec::new();
        write_completions(shell, &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn completions_cover_every_shell_and_subcommand() {
        for shell in [
            Shell::Bash,
            Shell::Zsh,
            Shell::Fish,
            Shell::PowerShell,
            Shell::Elvish,
        ] {
            let script = completion(shell);
            assert!(script.contains("hespa"), "{shell}: no bin name");
            for sub in ["daemon", "send", "completions", "man"] {
                assert!(script.contains(sub), "{shell}: missing `{sub}`");
            }
        }
        assert!(completion(Shell::Zsh).starts_with("#compdef hespa"));
        assert!(completion(Shell::Bash).contains("complete -F _hespa"));
    }

    #[test]
    fn broken_pipe_is_not_an_error() {
        let pipe = std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        assert!(ignore_broken_pipe(Err(anyhow::Error::new(pipe).context("writing"))).is_ok());
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(ignore_broken_pipe(Err(anyhow::Error::new(denied))).is_err());
    }

    #[test]
    fn generated_output_never_contains_env_values() {
        // Clap only prints `[env: NAME=value]` when the variable is set.
        let mut cmd = built_command();
        let help = cmd.render_long_help().to_string();
        assert!(help.contains("HESPA_URL"));
        assert!(!help.contains("HESPA_URL="));
    }

    #[test]
    fn man_pages_cover_subcommands() {
        let dir = tempfile::tempdir().unwrap();
        let written = write_man_pages(dir.path()).unwrap();
        let names: Vec<String> = written
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        for expected in [
            "hespa.1",
            "hespa-daemon.1",
            "hespa-bot-list.1",
            "hespa-completions.1",
        ] {
            assert!(names.iter().any(|n| n == expected), "missing {expected}");
        }
        assert!(!names.iter().any(|n| n.contains("-help")));
        let main = std::fs::read_to_string(dir.path().join("hespa.1")).unwrap();
        assert!(main.starts_with(".ie"), "not roff: {main:.40}");
        assert!(main.contains(".TH hespa 1"));

        let mut stdout_page = Vec::new();
        write_main_man_page(&mut stdout_page).unwrap();
        assert_eq!(String::from_utf8(stdout_page).unwrap(), main);
    }
}
