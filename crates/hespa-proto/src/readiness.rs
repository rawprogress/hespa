//! Plain-language helpers shared by every client's bot-creation flows (`hespa onboard`,
//! the TUI onboarding and New Bot modals, the Web PWA wizard mirrors them in
//! `frontend/src/lib/readiness.ts`):
//!
//! - [`EngineReadiness`]: whether a bot on an engine can run right now (installed and
//!   signed in), computed from the daemon's [`EngineAvailability`] list, plus the command
//!   that fixes it.
//! - [`PermissionMode::label`] / [`PermissionMode::plain_description`]: one sentence per
//!   permission mode saying what the bot may do without asking.

use crate::{EngineAvailability, EngineKind, OPENCODE_PRESET, PermissionMode};

/// How to install OpenCode, the agent behind OpenAI-compatible endpoint bots.
pub const OPENCODE_INSTALL_COMMAND: &str = "npm install -g opencode-ai";

/// Whether a bot on an engine can run right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineReadiness {
    /// Installed and signed in.
    Ready,
    /// Installed, but no sign-in was detected (detection can miss API-key setups, so
    /// clients warn instead of blocking).
    NeedsSignIn,
    /// The engine CLI is not on the daemon's `PATH`: a bot on it cannot run.
    NotInstalled,
    /// The daemon has not reported this engine (engine list not loaded yet, custom ACP
    /// command). Clients do not block on it.
    Unknown,
}

impl EngineReadiness {
    /// Whether a client should refuse to create a bot on this engine.
    pub const fn blocks_creation(self) -> bool {
        matches!(self, Self::NotInstalled)
    }

    /// Short status word for badges (`ready`, `sign in needed`, `not installed`).
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::NeedsSignIn => "sign in needed",
            Self::NotInstalled => "not installed",
            Self::Unknown => "not checked",
        }
    }
}

impl EngineAvailability {
    /// Readiness of this engine entry.
    pub const fn readiness(&self) -> EngineReadiness {
        match (self.available, self.logged_in) {
            (true, true) => EngineReadiness::Ready,
            (true, false) => EngineReadiness::NeedsSignIn,
            (false, _) => EngineReadiness::NotInstalled,
        }
    }
}

/// Readiness of `engine` in the daemon's engine list (`Unknown` when it is not listed).
pub fn engine_readiness(engines: &[EngineAvailability], engine: EngineKind) -> EngineReadiness {
    engines
        .iter()
        .find(|e| e.engine == engine)
        .map_or(EngineReadiness::Unknown, EngineAvailability::readiness)
}

/// Readiness of an ACP preset (`gemini`, `agy`, `opencode`, `goose`) from the `acp` entry.
/// Presets need no Hespa-side sign-in, so an installed preset counts as ready.
pub fn acp_preset_readiness(engines: &[EngineAvailability], preset: &str) -> EngineReadiness {
    engines
        .iter()
        .flat_map(|e| e.acp_presets.iter())
        .find(|p| p.name.eq_ignore_ascii_case(preset.trim()))
        .map_or(EngineReadiness::Unknown, |p| {
            if p.available {
                EngineReadiness::Ready
            } else {
                EngineReadiness::NotInstalled
            }
        })
}

/// Readiness of OpenAI-compatible endpoint bots: OpenCode must be on `PATH`.
pub fn endpoint_readiness(engines: &[EngineAvailability]) -> EngineReadiness {
    acp_preset_readiness(engines, OPENCODE_PRESET)
}

impl EngineKind {
    /// Official install command (or instruction) for the engine CLI.
    pub const fn install_command(self) -> &'static str {
        match self {
            Self::ClaudeCode => "curl -fsSL https://claude.ai/install.sh | bash",
            Self::Codex => "npm install -g @openai/codex",
            Self::Gemini => "npm install -g @google/gemini-cli",
            Self::Antigravity => "install the Google Antigravity CLI so that `agy` is on PATH",
            Self::Acp => "install an ACP agent on PATH (gemini, agy, opencode, goose)",
        }
    }

    /// Command that signs the engine CLI in, when it has one.
    pub const fn sign_in_command(self) -> Option<&'static str> {
        match self {
            Self::ClaudeCode => Some("claude auth login"),
            Self::Codex => Some("codex login"),
            // Gemini CLI signs in on its first interactive run.
            Self::Gemini => Some("gemini"),
            Self::Antigravity | Self::Acp => None,
        }
    }

    /// The command that makes a bot on this engine runnable, if any.
    pub const fn fix_command(self, readiness: EngineReadiness) -> Option<&'static str> {
        match readiness {
            EngineReadiness::NotInstalled => Some(self.install_command()),
            EngineReadiness::NeedsSignIn => self.sign_in_command(),
            EngineReadiness::Ready | EngineReadiness::Unknown => None,
        }
    }
}

/// One plain sentence describing a readiness problem, with the fix (`None` when ready).
pub fn readiness_message(
    engine_name: &str,
    readiness: EngineReadiness,
    fix: Option<&str>,
) -> Option<String> {
    let fix_part = |verb: &str| fix.map_or_else(String::new, |cmd| format!(" {verb}: `{cmd}`"));
    match readiness {
        EngineReadiness::Ready | EngineReadiness::Unknown => None,
        EngineReadiness::NotInstalled => Some(format!(
            "{engine_name} is not installed, so a bot on it cannot run.{}",
            fix_part("Install it")
        )),
        EngineReadiness::NeedsSignIn => Some(format!(
            "{engine_name} is installed but not signed in.{}",
            fix_part("Sign in")
        )),
    }
}

/// Permission mode a new bot gets when the user does not pick one. Autonomous work is the
/// documented default (`docs/site/src/concepts/permissions.md`); every client shows it as
/// "(default)" next to its plain-language description.
pub const DEFAULT_PERMISSION_MODE: PermissionMode = PermissionMode::BypassPermissions;

impl PermissionMode {
    /// Human label used in pickers (`Autonomous (bypass)`, `Ask first (manual)`, ...).
    pub const fn label(self) -> &'static str {
        match self {
            Self::BypassPermissions => "Autonomous (bypass)",
            Self::AcceptEdits => "Edit files (acceptEdits)",
            Self::Plan => "Plan only (plan)",
            Self::Manual => "Ask first (manual)",
            Self::DontAsk => "Never ask, deny (dontAsk)",
            Self::Auto => "Auto review (auto)",
        }
    }

    /// One plain sentence: what a bot in this mode may do without asking you.
    pub const fn plain_description(self) -> &'static str {
        match self {
            Self::BypassPermissions => {
                "Runs shell commands, edits files and uses the network without asking you."
            }
            Self::AcceptEdits => {
                "Edits files in its workspace without asking; asks before shell commands and other risky actions."
            }
            Self::Plan => {
                "Only reads and plans; shows you a plan to approve before it changes anything."
            }
            Self::Manual => "Asks you before every shell command, file edit or other risky action.",
            Self::DontAsk => "Never asks you; anything that would need your approval is refused.",
            Self::Auto => {
                "The engine's reviewer allows safe actions and asks you about risky ones (Claude Code, Codex)."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AcpPresetInfo;

    fn avail(engine: EngineKind, available: bool, logged_in: bool) -> EngineAvailability {
        EngineAvailability {
            engine,
            available,
            version: None,
            logged_in,
            models: Vec::new(),
            acp_presets: Vec::new(),
        }
    }

    #[test]
    fn readiness_from_availability() {
        let engines = vec![
            avail(EngineKind::ClaudeCode, true, true),
            avail(EngineKind::Codex, true, false),
            avail(EngineKind::Antigravity, false, false),
        ];
        assert_eq!(
            engine_readiness(&engines, EngineKind::ClaudeCode),
            EngineReadiness::Ready
        );
        assert_eq!(
            engine_readiness(&engines, EngineKind::Codex),
            EngineReadiness::NeedsSignIn
        );
        assert_eq!(
            engine_readiness(&engines, EngineKind::Antigravity),
            EngineReadiness::NotInstalled
        );
        assert_eq!(
            engine_readiness(&engines, EngineKind::Gemini),
            EngineReadiness::Unknown
        );
        assert!(EngineReadiness::NotInstalled.blocks_creation());
        assert!(!EngineReadiness::NeedsSignIn.blocks_creation());
        assert!(!EngineReadiness::Unknown.blocks_creation());
    }

    #[test]
    fn endpoint_readiness_follows_opencode_preset() {
        let mut acp = avail(EngineKind::Acp, true, true);
        assert_eq!(endpoint_readiness(&[]), EngineReadiness::Unknown);
        acp.acp_presets.push(AcpPresetInfo {
            name: OPENCODE_PRESET.to_owned(),
            display_name: "OpenCode".to_owned(),
            command: "opencode".to_owned(),
            args: vec!["acp".to_owned()],
            available: false,
            version: None,
        });
        assert_eq!(
            endpoint_readiness(std::slice::from_ref(&acp)),
            EngineReadiness::NotInstalled
        );
        acp.acp_presets[0].available = true;
        assert_eq!(endpoint_readiness(&[acp]), EngineReadiness::Ready);
    }

    #[test]
    fn fix_commands_and_messages() {
        assert_eq!(
            EngineKind::ClaudeCode.fix_command(EngineReadiness::NeedsSignIn),
            Some("claude auth login")
        );
        assert_eq!(
            EngineKind::Codex.fix_command(EngineReadiness::NotInstalled),
            Some("npm install -g @openai/codex")
        );
        assert_eq!(EngineKind::Codex.fix_command(EngineReadiness::Ready), None);
        let msg = readiness_message(
            "Codex CLI",
            EngineReadiness::NotInstalled,
            Some("npm install -g @openai/codex"),
        );
        assert_eq!(
            msg.as_deref(),
            Some(
                "Codex CLI is not installed, so a bot on it cannot run. Install it: `npm install -g @openai/codex`"
            )
        );
        assert_eq!(
            readiness_message("Antigravity CLI", EngineReadiness::NeedsSignIn, None).as_deref(),
            Some("Antigravity CLI is installed but not signed in.")
        );
        assert!(readiness_message("x", EngineReadiness::Ready, Some("y")).is_none());
    }

    #[test]
    fn every_permission_mode_has_a_sentence() {
        for mode in [
            PermissionMode::BypassPermissions,
            PermissionMode::AcceptEdits,
            PermissionMode::Plan,
            PermissionMode::Manual,
            PermissionMode::DontAsk,
            PermissionMode::Auto,
        ] {
            assert!(mode.plain_description().ends_with('.'));
            assert!(
                mode.label().contains(mode.as_cli_arg())
                    || mode == PermissionMode::BypassPermissions
            );
        }
        assert_eq!(DEFAULT_PERMISSION_MODE, PermissionMode::default());
    }
}
