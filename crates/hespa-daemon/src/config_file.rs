//! `config.toml` writes owned by the daemon: the rolling backup ring
//! (`config.toml.bak.1..5` + `config.toml.last-good`) and format-preserving channel
//! allowlist updates for approved DM pairings.
//!
//! The CLI reuses the same ring helpers, so every writer rotates backups identically.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use hespa_proto::{ChannelKind, HespaConfig};
use toml_edit::{Array, DocumentMut, Item, Table, value};

/// Number of rolling backup generations kept beside `config.toml` (`config.toml.bak.1..5`).
pub const CONFIG_BACKUP_RING_SIZE: usize = 5;

/// Serializes daemon-side read-modify-write cycles on `config.toml`.
static CONFIG_WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Returns the path for rolling backup slot `1..=CONFIG_BACKUP_RING_SIZE` (`config.toml.bak.<slot>`).
#[must_use]
pub fn backup_ring_path(config_path: &Path, slot: usize) -> PathBuf {
    let mut os = config_path.as_os_str().to_os_string();
    os.push(format!(".bak.{slot}"));
    PathBuf::from(os)
}

/// Returns the `config.toml.last-good` rollback snapshot path.
#[must_use]
pub fn last_good_path(config_path: &Path) -> PathBuf {
    let mut os = config_path.as_os_str().to_os_string();
    os.push(".last-good");
    PathBuf::from(os)
}

/// Captures a `config.toml.last-good` snapshot of the current on-disk config if it exists and
/// is valid TOML.
pub fn save_last_good_backup(config_path: &Path) -> std::io::Result<()> {
    if !config_path.exists() {
        return Ok(());
    }
    let raw = fs::read_to_string(config_path)?;
    if toml::from_str::<HespaConfig>(&raw).is_ok() {
        fs::write(last_good_path(config_path), raw)?;
    }
    Ok(())
}

/// Rotates `config.toml.bak.1..5` and copies the current `config.toml` into `.bak.1`.
pub fn rotate_config_backup_ring(config_path: &Path) -> std::io::Result<()> {
    if !config_path.exists() {
        return Ok(());
    }
    for slot in (1..CONFIG_BACKUP_RING_SIZE).rev() {
        let src = backup_ring_path(config_path, slot);
        let dst = backup_ring_path(config_path, slot + 1);
        if src.exists() {
            let _ = fs::rename(&src, &dst);
        }
    }
    fs::copy(config_path, backup_ring_path(config_path, 1))?;
    save_last_good_backup(config_path)
}

/// Adds an approved pairing's `external_id` to the channel allowlist in `config.toml`.
///
/// Edits are format-preserving (comments and unrelated keys stay intact), the previous file is
/// rotated into the backup ring first, and the write is atomic. Returns `Ok(false)` when the id
/// was already allowlisted (nothing written).
pub fn persist_pairing_allowlist(
    config_path: &Path,
    channel: ChannelKind,
    external_id: &str,
) -> Result<bool, String> {
    let _guard = CONFIG_WRITE_LOCK
        .lock()
        .map_err(|_| "config write lock poisoned".to_owned())?;
    let raw = match fs::read_to_string(config_path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("failed reading {}: {err}", config_path.display())),
    };
    let Some(updated) = with_pairing_allowlisted(&raw, channel, external_id)? else {
        return Ok(false);
    };
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating {}: {e}", parent.display()))?;
    }
    rotate_config_backup_ring(config_path)
        .map_err(|e| format!("failed rotating config backups: {e}"))?;
    let mut tmp = config_path.as_os_str().to_os_string();
    tmp.push(".pairing.tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, &updated).map_err(|e| format!("failed writing {}: {e}", tmp.display()))?;
    fs::rename(&tmp, config_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed replacing {}: {e}", config_path.display())
    })?;
    let last_good = last_good_path(config_path);
    if !last_good.exists() {
        let _ = fs::write(last_good, &updated);
    }
    Ok(true)
}

/// Pure variant of [`persist_pairing_allowlist`] over TOML text. Returns `Ok(None)` when the id
/// is already allowlisted.
pub fn with_pairing_allowlisted(
    raw: &str,
    channel: ChannelKind,
    external_id: &str,
) -> Result<Option<String>, String> {
    let ext = external_id.trim();
    if ext.is_empty() {
        return Err(format!("cannot allowlist an empty {} id", channel.as_str()));
    }
    let mut doc: DocumentMut = raw
        .parse()
        .map_err(|e| format!("config.toml is not valid TOML: {e}"))?;

    let (section, list_key, token_defaults): (&str, &str, &[(&str, &str)]) = match channel {
        ChannelKind::Telegram => (
            "telegram",
            "allowed_chat_ids",
            &[("bot_token_env", "HESPA_TELEGRAM_BOT_TOKEN")],
        ),
        ChannelKind::Discord => (
            "discord",
            "allowed_channel_ids",
            &[("bot_token_env", "HESPA_DISCORD_BOT_TOKEN")],
        ),
        ChannelKind::Slack => (
            "slack",
            "allowed_channel_ids",
            &[
                ("bot_token_env", "HESPA_SLACK_BOT_TOKEN"),
                ("app_token_env", "HESPA_SLACK_APP_TOKEN"),
            ],
        ),
        // These bridges only issue pairing codes while their section is configured; a
        // section can't be created here because it needs account details.
        ChannelKind::Matrix => ("matrix", "allowed_room_ids", &[]),
        ChannelKind::Signal => ("signal", "allowed_chat_ids", &[]),
        ChannelKind::Email => ("email", "allowed_senders", &[]),
    };
    if token_defaults.is_empty() && !doc.contains_key(section) {
        return Err(format!(
            "add a `[{section}]` section to config.toml before approving {} pairings",
            channel.label()
        ));
    }

    let entry = doc.entry(section).or_insert_with(|| {
        let mut table = Table::new();
        for (key, env) in token_defaults {
            table.insert(key, value(*env));
        }
        table.insert("default_bot", value("default"));
        Item::Table(table)
    });
    let Some(table) = entry.as_table_like_mut() else {
        return Err(format!("`{section}` in config.toml is not a table"));
    };
    let list = table
        .entry(list_key)
        .or_insert(Item::Value(Array::new().into()));
    let Some(array) = list.as_array_mut() else {
        return Err(format!(
            "`{section}.{list_key}` in config.toml is not an array"
        ));
    };

    if channel == ChannelKind::Telegram {
        let chat_id: i64 = ext
            .parse()
            .map_err(|_| format!("invalid Telegram chat_id `{ext}`"))?;
        if array.iter().any(|v| v.as_integer() == Some(chat_id)) {
            return Ok(None);
        }
        array.push(chat_id);
    } else {
        if array
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.trim() == ext))
        {
            return Ok(None);
        }
        array.push(ext);
    }

    let out = doc.to_string();
    toml::from_str::<HespaConfig>(&out)
        .map_err(|e| format!("updated config.toml would not load: {e}"))?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_allowlist_edit_preserves_comments_and_is_idempotent() {
        let raw = "# my settings\ntheme = \"neutral\"\n\n[telegram]\n# token lives in env\nbot_token_env = \"TG\"\nallowed_chat_ids = [1]\ndefault_bot = \"coder\"\n";
        let out = with_pairing_allowlisted(raw, ChannelKind::Telegram, " 42 ")
            .expect("edit")
            .expect("changed");
        assert!(out.contains("# my settings"));
        assert!(out.contains("# token lives in env"));
        let cfg: HespaConfig = toml::from_str(&out).expect("valid");
        let tg = cfg.telegram.expect("telegram");
        assert_eq!(tg.allowed_chat_ids, vec![1, 42]);
        assert_eq!(tg.default_bot, "coder");
        assert!(
            with_pairing_allowlisted(&out, ChannelKind::Telegram, "42")
                .expect("edit")
                .is_none()
        );
        assert!(with_pairing_allowlisted(&out, ChannelKind::Telegram, "abc").is_err());
        assert!(with_pairing_allowlisted(&out, ChannelKind::Telegram, " ").is_err());
    }

    #[test]
    fn pairing_allowlist_creates_missing_channel_sections() {
        let out = with_pairing_allowlisted("", ChannelKind::Slack, "D012345")
            .expect("edit")
            .expect("changed");
        let out = with_pairing_allowlisted(&out, ChannelKind::Discord, "998877")
            .expect("edit")
            .expect("changed");
        let cfg: HespaConfig = toml::from_str(&out).expect("valid");
        let slack = cfg.slack.expect("slack");
        assert_eq!(slack.allowed_channel_ids, vec!["D012345"]);
        assert_eq!(slack.app_token_env, "HESPA_SLACK_APP_TOKEN");
        assert!(slack.push_postfach);
        let discord = cfg.discord.expect("discord");
        assert_eq!(discord.allowed_channel_ids, vec!["998877"]);
        assert_eq!(discord.bot_token_env, "HESPA_DISCORD_BOT_TOKEN");
    }

    #[test]
    fn pairing_allowlist_extends_matrix_and_signal_but_never_invents_their_sections() {
        assert!(with_pairing_allowlisted("", ChannelKind::Matrix, "!room:example.org").is_err());
        assert!(with_pairing_allowlisted("", ChannelKind::Signal, "+15550001").is_err());
        let raw = "[matrix]\nhomeserver_url = \"https://m.example\"\naccess_token_env = \"MX\"\ndefault_bot = \"coder\"\n\n[signal]\naccount = \"+15550000\"\ndefault_bot = \"coder\"\n";
        let out = with_pairing_allowlisted(raw, ChannelKind::Matrix, "!room:example.org")
            .expect("edit")
            .expect("changed");
        let out = with_pairing_allowlisted(&out, ChannelKind::Signal, "+15550001")
            .expect("edit")
            .expect("changed");
        let cfg: HespaConfig = toml::from_str(&out).expect("valid");
        assert_eq!(
            cfg.matrix.expect("matrix").allowed_room_ids,
            vec!["!room:example.org"]
        );
        assert_eq!(
            cfg.signal.expect("signal").allowed_chat_ids,
            vec!["+15550001"]
        );
    }

    #[test]
    fn persist_pairing_allowlist_rotates_backups_and_writes_atomically() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("config.toml");
        fs::write(&path, "theme = \"neutral\"\n").expect("seed");

        assert!(persist_pairing_allowlist(&path, ChannelKind::Telegram, "42").expect("persist"));
        assert!(!persist_pairing_allowlist(&path, ChannelKind::Telegram, "42").expect("noop"));
        assert!(persist_pairing_allowlist(&path, ChannelKind::Discord, "dc-1").expect("persist"));

        let cfg: HespaConfig =
            toml::from_str(&fs::read_to_string(&path).expect("read")).expect("valid");
        assert_eq!(cfg.telegram.expect("tg").allowed_chat_ids, vec![42]);
        assert_eq!(
            cfg.discord.expect("dc").allowed_channel_ids,
            vec!["dc-1".to_owned()]
        );
        // Two real writes -> two ring generations; the first holds the original file.
        assert_eq!(
            fs::read_to_string(backup_ring_path(&path, 2)).expect("bak2"),
            "theme = \"neutral\"\n"
        );
        assert!(backup_ring_path(&path, 1).exists());
        assert!(!backup_ring_path(&path, 3).exists());
        assert!(last_good_path(&path).exists());

        // Invalid TOML is never overwritten.
        let broken = tmp.path().join("broken.toml");
        fs::write(&broken, "[telegram\n").expect("seed");
        assert!(persist_pairing_allowlist(&broken, ChannelKind::Telegram, "1").is_err());
        assert_eq!(fs::read_to_string(&broken).expect("read"), "[telegram\n");
    }
}
