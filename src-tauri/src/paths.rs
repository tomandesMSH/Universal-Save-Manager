//! Placeholder expansion and globbing for save paths in manifests.
//!
//! `{steam_userdata}/*/531510/remote/JSBSave_SaveData` becomes one concrete
//! file per Steam account that has played the game.

use std::path::{Path, PathBuf};

/// `USM_DATA_DIR` overrides the location (portable installs, tests).
pub fn app_data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("USM_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Universal Save Manager")
}

pub fn steam_dir() -> PathBuf {
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Valve\Steam") {
            if let Ok(p) = key.get_value::<String, _>("SteamPath") {
                let p = PathBuf::from(p);
                if p.is_dir() {
                    return p;
                }
            }
        }
        PathBuf::from(r"C:\Program Files (x86)\Steam")
    }
    #[cfg(not(windows))]
    {
        let home = dirs::home_dir().unwrap_or_default();
        let linux = home.join(".local/share/Steam");
        if linux.is_dir() {
            linux
        } else {
            home.join("Library/Application Support/Steam")
        }
    }
}

pub const PLACEHOLDERS: &[&str] = &[
    "steam",
    "steam_userdata",
    "appdata",
    "localappdata",
    "locallow",
    "documents",
    "savedgames",
    "home",
];

fn placeholder(name: &str) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    Some(match name {
        "steam" => steam_dir(),
        "steam_userdata" => steam_dir().join("userdata"),
        "appdata" => dirs::config_dir()?,
        "localappdata" => dirs::data_local_dir()?,
        "locallow" => home.join("AppData").join("LocalLow"),
        "documents" => dirs::document_dir()?,
        "savedgames" => home.join("Saved Games"),
        "home" => home,
        _ => return None,
    })
}

/// Expand `{name}` placeholders into a glob pattern. Expanded values are
/// escaped so `Program Files (x86)` or a `[` in a user name can't act as glob
/// syntax; only the manifest's own `*` and `?` do.
pub fn expand(template: &str) -> Result<String, String> {
    expand_with(template, true)
}

/// Expand placeholders into a plain path, no glob escaping.
pub fn expand_plain(template: &str) -> Result<String, String> {
    expand_with(template, false)
}

fn expand_with(template: &str, escape: bool) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let end = rest[start..]
            .find('}')
            .ok_or_else(|| format!("unclosed `{{` in `{template}`"))?
            + start;
        let name = &rest[start + 1..end];
        let value = placeholder(name).ok_or_else(|| {
            format!("unknown placeholder `{{{name}}}` (known: {})", PLACEHOLDERS.join(", "))
        })?;
        let value = value.to_string_lossy();
        out.push_str(&if escape { glob::Pattern::escape(&value) } else { value.into_owned() });
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// All existing files matching any of the templates, sorted, de-duplicated.
pub fn resolve(templates: &[String]) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = templates
        .iter()
        .filter_map(|t| expand(t).ok())
        .filter_map(|p| glob::glob(&p).ok())
        .flat_map(|g| g.filter_map(Result::ok))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.dedup();
    found
}

/// Stable path for a save file inside the snapshot repo:
/// `<save_id>/C/Users/.../file`.
pub fn repo_path(save_id: &str, file: &Path) -> String {
    let s = file.to_string_lossy().replace('\\', "/").replace(':', "");
    format!("{save_id}/{}", s.trim_start_matches('/'))
}
