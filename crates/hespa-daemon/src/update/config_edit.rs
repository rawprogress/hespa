//! Format-preserving edits of `config.toml` (`[update] auto = …`).

use std::fs;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, value};

/// Sets `[update] auto = <enabled>` in `config.toml`, keeping every other
/// key, comment, and formatting intact. Creates the file when missing.
pub fn set_update_auto(config_path: &Path, enabled: bool) -> Result<(), String> {
    let raw = match fs::read_to_string(config_path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("failed reading {}: {err}", config_path.display())),
    };
    let updated = with_update_auto(&raw, enabled)?;
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut tmp = config_path.as_os_str().to_os_string();
    tmp.push(".update.tmp");
    let tmp = std::path::PathBuf::from(tmp);
    fs::write(&tmp, updated).map_err(|e| format!("failed writing {}: {e}", tmp.display()))?;
    fs::rename(&tmp, config_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed replacing {}: {e}", config_path.display())
    })
}

/// Pure variant of [`set_update_auto`] over TOML text.
pub fn with_update_auto(raw: &str, enabled: bool) -> Result<String, String> {
    let mut doc: DocumentMut = raw
        .parse()
        .map_err(|e| format!("config.toml is not valid TOML: {e}"))?;
    let entry = doc.entry("update").or_insert(Item::Table(Table::new()));
    let Some(table) = entry.as_table_like_mut() else {
        return Err("`update` in config.toml is not a table".to_owned());
    };
    table.insert("auto", value(enabled));
    Ok(doc.to_string())
}
