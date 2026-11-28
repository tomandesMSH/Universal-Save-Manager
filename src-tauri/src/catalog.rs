//! Plugin catalog: the list of game handlers published in the plugins
//! repository, and installing, updating and removing them.
//!
//! The catalog is `index.json` in the plugins repository. Each entry names a
//! TOML file next to it and its SHA-256; a download is only installed when the
//! hash matches and the manifest parses.

use crate::paths;
use crate::plugin::{self, plugins_dir};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;

const REPO_SLUG: &str = "tomandesMSH/Universal-Save-Manager-Plugins";
const BRANCH: &str = "main";
pub const PLUGINS_REPO: &str = "https://github.com/tomandesMSH/Universal-Save-Manager-Plugins";

fn raw_url(rev: &str) -> String {
    format!("https://raw.githubusercontent.com/{REPO_SLUG}/{rev}/index.json")
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("UniversalSaveManager/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(20))
        .build()?)
}

/// The latest commit of the plugins branch. raw.githubusercontent.com caches
/// `main` for minutes, so a new plugin would stay invisible; files at a fixed
/// commit never change, and pinning one commit also keeps index.json and the
/// plugin files it lists in step.
async fn latest_commit() -> Result<String> {
    let res = client()?
        .get(format!("https://api.github.com/repos/{REPO_SLUG}/commits/{BRANCH}"))
        .header("Accept", "application/vnd.github.sha")
        .send()
        .await?;
    if !res.status().is_success() {
        bail!("GitHub answered {}", res.status());
    }
    let sha = res.text().await?.trim().to_string();
    if sha.len() != 40 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("unexpected commit id from GitHub");
    }
    Ok(sha)
}

/// Where to read the catalog from. `USM_CATALOG_URL` points at another
/// catalog: a URL or a local file path (for testing plugins before
/// publishing them). Otherwise the latest commit of the plugins repository,
/// falling back to the branch (possibly a few minutes stale) when the GitHub
/// API can't be reached or its hourly limit is used up.
pub async fn catalog_url() -> String {
    if let Some(u) = std::env::var("USM_CATALOG_URL").ok().filter(|s| !s.is_empty()) {
        return u;
    }
    match latest_commit().await {
        Ok(sha) => raw_url(&sha),
        Err(_) => raw_url(BRANCH),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub steam_app_id: Option<u32>,
    #[serde(default)]
    pub min_app_version: Option<String>,
    /// Path of the TOML file relative to index.json.
    pub file: String,
    pub sha256: String,
    /// Every save path pattern, used to tell whether the game is on this PC.
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Index {
    schema: u32,
    plugins: Vec<CatalogEntry>,
}

#[derive(Debug, Serialize)]
pub struct CatalogItem {
    #[serde(flatten)]
    pub entry: CatalogEntry,
    pub installed_version: Option<String>,
    pub update_available: bool,
    /// Save files of this game exist on this PC.
    pub detected: bool,
    /// This app version can load the plugin (see `min_app_version`).
    pub compatible: bool,
}

#[derive(Debug, Serialize)]
pub struct Catalog {
    pub url: String,
    pub repo: String,
    pub items: Vec<CatalogItem>,
}

fn is_remote(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

async fn fetch(url: &str) -> Result<Vec<u8>> {
    if !is_remote(url) {
        return std::fs::read(url).with_context(|| format!("reading {url}"));
    }
    let res = client()?.get(url).send().await.with_context(|| format!("could not reach {url}"))?;
    if !res.status().is_success() {
        bail!("{url} answered {}", res.status());
    }
    Ok(res.bytes().await?.to_vec())
}

fn sibling(index_url: &str, file: &str) -> Result<String> {
    if file.contains("..") || file.starts_with('/') || file.contains('\\') || file.contains(':') {
        bail!("catalog entry has an unsafe file path `{file}`");
    }
    let base = index_url.rsplit_once('/').map(|(b, _)| b).unwrap_or(".");
    Ok(format!("{base}/{file}"))
}

async fn index(url: &str) -> Result<Vec<CatalogEntry>> {
    let bytes = fetch(url).await?;
    let idx: Index = serde_json::from_slice(&bytes).context("catalog is not valid")?;
    if idx.schema != 1 {
        bail!("catalog format {} is newer than this app understands; update Universal Save Manager", idx.schema);
    }
    Ok(idx.plugins)
}

/// Compare dotted versions numerically; non-numeric parts count as 0.
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| s.split('.').map(|p| p.trim().parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (x, y) = (parse(a), parse(b));
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p > q;
        }
    }
    false
}

/// `installed`: game id -> installed version ("0" when the manifest has none).
pub async fn list(installed: HashMap<String, String>) -> Result<Catalog> {
    let url = catalog_url().await;
    let entries = index(&url).await?;
    let items = entries
        .into_iter()
        .map(|e| {
            let installed_version = installed.get(&e.id).cloned();
            CatalogItem {
                update_available: installed_version.as_deref().is_some_and(|v| newer(&e.version, v)),
                detected: !paths::resolve(&e.paths).is_empty(),
                compatible: e.min_app_version.as_deref().is_none_or(|m| !newer(m, plugin::APP_VERSION)),
                installed_version,
                entry: e,
            }
        })
        .collect();
    Ok(Catalog { url, repo: PLUGINS_REPO.into(), items })
}

pub fn installed_path(id: &str) -> PathBuf {
    plugins_dir().join(format!("{id}.toml"))
}

pub async fn install(id: &str) -> Result<CatalogEntry> {
    let url = catalog_url().await;
    let entry = index(&url)
        .await?
        .into_iter()
        .find(|e| e.id == id)
        .with_context(|| format!("`{id}` is not in the catalog"))?;
    let bytes = fetch(&sibling(&url, &entry.file)?).await?;
    let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if !hash.eq_ignore_ascii_case(&entry.sha256) {
        bail!("download of {} does not match the catalog checksum; try again later", entry.name);
    }
    let text = String::from_utf8(bytes).context("plugin is not UTF-8 text")?;
    let game = plugin::parse(&entry.file, &text).context("plugin does not load in this version of the app")?;
    if game.manifest.id != entry.id {
        bail!("plugin file declares id `{}`, catalog says `{}`", game.manifest.id, entry.id);
    }
    let dest = installed_path(id);
    std::fs::create_dir_all(plugins_dir())?;
    let tmp = dest.with_extension("toml.download");
    std::fs::write(&tmp, &text)?;
    std::fs::rename(&tmp, &dest)?;
    Ok(entry)
}

/// Remove an installed plugin file. Snapshots of the game are kept.
pub fn uninstall(id: &str) -> Result<()> {
    let p = installed_path(id);
    if !p.is_file() {
        bail!("{id} was not installed from the catalog; delete its file in the plugins folder instead");
    }
    std::fs::remove_file(p)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert!(super::newer("1.0.1", "1.0.0"));
        assert!(super::newer("1.10", "1.9"));
        assert!(!super::newer("1.0", "1.0.0"));
        assert!(!super::newer("0.9", "1.0"));
    }

    #[test]
    fn sibling_paths() {
        let u = "https://example.com/repo/main/index.json";
        assert_eq!(super::sibling(u, "plugins/a.toml").unwrap(), "https://example.com/repo/main/plugins/a.toml");
        assert!(super::sibling(u, "../x.toml").is_err());
        assert!(super::sibling(u, "C:/x.toml").is_err());
    }
}
