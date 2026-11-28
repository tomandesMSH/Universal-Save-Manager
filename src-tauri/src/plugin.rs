//! Game plugins: one TOML manifest per game describing where its saves live,
//! how to decode them and which fields deserve a quick-edit control.
//!
//! Manifests live in `<app data>/plugins/` as `<id>.toml` (installed from the
//! catalog, see `catalog.rs`) or `<dir>/game.toml` (written by hand). When
//! two files declare the same `id`, the later one in name order wins.

use crate::codec::{Pipeline, StageSpec};
use crate::paths;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};


#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameManifest {
    pub id: String,
    pub name: String,
    /// Plugin version, compared with the catalog to offer updates.
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Oldest app version that understands this manifest (new field types,
    /// codecs). Older apps refuse it with a clear message.
    #[serde(default)]
    pub min_app_version: Option<String>,
    #[serde(default)]
    pub steam_app_id: Option<u32>,
    /// Shown above the editor: Steam Cloud, anti-cheat, known quirks.
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(rename = "save")]
    pub saves: Vec<SaveManifest>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveManifest {
    pub id: String,
    pub label: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub pipeline: Vec<StageSpec>,
    #[serde(default, rename = "field")]
    pub fields: Vec<FieldDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldDef {
    pub label: String,
    /// Dotted path into the decoded JSON, `a.b.0.c` or `a.b[0].c`.
    #[serde(default)]
    pub path: String,
    /// For saves that decode to text (XML, ini): a regular expression whose
    /// first capture group is the value, e.g. `<money>(\d+)</money>`. The
    /// first match in the file is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regex: Option<String>,
    #[serde(rename = "type", default = "default_field_type")]
    pub ty: String,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    /// For `type = "choice"`: stored value -> label shown in a dropdown,
    /// e.g. `options = { 13 = "Toy Knife", 14 = "Tough Glove" }`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
}

impl FieldDef {
    /// What identifies the field in a save: its path or its regex.
    pub fn key(&self) -> &str {
        self.regex.as_deref().unwrap_or(&self.path)
    }

    pub fn compiled_regex(&self) -> Option<regex::Regex> {
        self.regex.as_deref().and_then(|r| regex::Regex::new(r).ok())
    }
}

fn default_field_type() -> String {
    "string".into()
}

pub const FIELD_TYPES: &[&str] = &["int", "float", "bool", "string", "json", "choice"];

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct Game {
    pub manifest: GameManifest,
    pub pipelines: Vec<Pipeline>,
    pub source: String,
}

impl Game {
    pub fn save(&self, id: &str) -> Result<(&SaveManifest, &Pipeline)> {
        self.manifest
            .saves
            .iter()
            .zip(&self.pipelines)
            .find(|(s, _)| s.id == id)
            .with_context(|| format!("game `{}` has no save `{id}`", self.manifest.id))
    }

    /// Every existing save file of this game, with the save it belongs to.
    pub fn files(&self) -> Vec<(&SaveManifest, PathBuf)> {
        self.manifest
            .saves
            .iter()
            .flat_map(|s| paths::resolve(&s.paths).into_iter().map(move |p| (s, p)))
            .collect()
    }

    /// Which save a live file belongs to, so callers can't make the backend
    /// read or write arbitrary paths.
    pub fn owns(&self, save_id: &str, file: &Path) -> Result<()> {
        let (save, _) = self.save(save_id)?;
        if paths::resolve(&save.paths).iter().any(|p| p == file) {
            Ok(())
        } else {
            bail!("{} is not a `{save_id}` file of {}", file.display(), self.manifest.name)
        }
    }
}

pub fn parse(source: &str, text: &str) -> Result<Game> {
    // Read min_app_version before the strict parse: a manifest for a newer
    // app may use fields this one doesn't know, and "unknown field" would
    // hide the real reason.
    let loose: toml::Table = toml::from_str(text)?;
    if let Some(min) = loose.get("min_app_version").and_then(|v| v.as_str()) {
        if crate::catalog::newer(min, APP_VERSION) {
            bail!("needs Universal Save Manager {min} or newer (this is {APP_VERSION}); update the app");
        }
    }
    let manifest: GameManifest = toml::from_str(text)?;
    let valid_id = |s: &str| {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if !valid_id(&manifest.id) {
        bail!("id `{}` may only use letters, digits, `-` and `_`", manifest.id);
    }
    if manifest.saves.is_empty() {
        bail!("needs at least one [[save]]");
    }
    let mut seen = HashSet::new();
    let mut pipelines = Vec::new();
    for s in &manifest.saves {
        if !valid_id(&s.id) || !seen.insert(s.id.clone()) {
            bail!("save id `{}` is invalid or used twice", s.id);
        }
        for p in &s.paths {
            paths::expand(p).map_err(anyhow::Error::msg).with_context(|| format!("save `{}`", s.id))?;
        }
        let pipe = Pipeline::new(&s.pipeline).with_context(|| format!("save `{}`", s.id))?;
        let output = pipe.output_kind();
        pipelines.push(pipe);
        let mut keys = HashSet::new();
        for f in &s.fields {
            match &f.regex {
                Some(_) if !f.path.is_empty() => bail!("field `{}`: use `path` or `regex`, not both", f.label),
                Some(r) => {
                    let re = regex::Regex::new(r).with_context(|| format!("field `{}`: bad regex", f.label))?;
                    if re.captures_len() < 2 {
                        bail!("field `{}`: the regex needs a capture group around the value", f.label);
                    }
                    if output != "text" {
                        bail!("field `{}`: regex fields need a pipeline that ends in text (this one ends in {output})", f.label);
                    }
                }
                None if f.path.is_empty() => bail!("field `{}`: needs `path` or `regex`", f.label),
                None if output != "json" => bail!(
                    "field `{}`: path fields need a pipeline that ends in json (this one ends in {output}); use `regex` for text",
                    f.label
                ),
                None => {}
            }
            if !keys.insert(f.key().to_string()) {
                bail!("field `{}`: another field of this save has the same {}", f.label, if f.regex.is_some() { "regex" } else { "path" });
            }
            if !FIELD_TYPES.contains(&f.ty.as_str()) {
                bail!("field `{}`: unknown type `{}` (known: {})", f.label, f.ty, FIELD_TYPES.join(", "));
            }
            if (f.ty == "choice") == f.options.is_empty() {
                bail!("field `{}`: `options` goes with type = \"choice\" and only with it", f.label);
            }
        }
    }
    Ok(Game { manifest, pipelines, source: source.to_string() })
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginError {
    pub source: String,
    pub message: String,
}

#[derive(Default)]
pub struct Registry {
    pub games: Vec<Game>,
    pub errors: Vec<PluginError>,
}

pub fn plugins_dir() -> PathBuf {
    paths::app_data_dir().join("plugins")
}

impl Registry {
    pub fn load() -> Self {
        let mut reg = Registry::default();
        let dir = plugins_dir();
        let _ = std::fs::create_dir_all(&dir);
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter_map(|p| {
                if p.is_dir() {
                    Some(p.join("game.toml")).filter(|g| g.is_file())
                } else {
                    Some(p).filter(|p| p.extension().is_some_and(|e| e == "toml"))
                }
            })
            .collect();
        files.sort();
        for f in files {
            let src = f.display().to_string();
            match std::fs::read_to_string(&f) {
                Ok(text) => reg.add(&src, &text),
                Err(e) => reg.errors.push(PluginError { source: src, message: e.to_string() }),
            }
        }
        reg.games.sort_by(|a, b| a.manifest.name.to_lowercase().cmp(&b.manifest.name.to_lowercase()));
        reg
    }

    fn add(&mut self, source: &str, text: &str) {
        match parse(source, text) {
            Ok(g) => {
                self.games.retain(|x| x.manifest.id != g.manifest.id);
                self.games.push(g);
            }
            Err(e) => self.errors.push(PluginError { source: source.into(), message: format!("{e:#}") }),
        }
    }

    pub fn game(&self, id: &str) -> Result<&Game> {
        self.games
            .iter()
            .find(|g| g.manifest.id == id)
            .with_context(|| format!("no plugin for game `{id}`"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn minimal_manifest() {
        let g = super::parse(
            "t",
            "id = \"x\"\nname = \"X\"\nversion = \"1.2.0\"\n[[save]]\nid = \"s\"\nlabel = \"S\"\npaths = [\"{home}/x.json\"]\npipeline = [\"utf8\", \"json\"]\n",
        )
        .unwrap();
        assert_eq!(g.manifest.version.as_deref(), Some("1.2.0"));
        assert!(super::parse("t", "id = \"bad id\"\nname = \"X\"\n[[save]]\nid = \"s\"\nlabel = \"S\"\npaths = []\n").is_err());
    }
}

#[cfg(test)]
mod choice_tests {
    const BASE: &str = "id = \"x\"\nname = \"X\"\n[[save]]\nid = \"s\"\nlabel = \"S\"\npaths = [\"{home}/x\"]\npipeline = [\"utf8\", \"lines\"]\n";

    #[test]
    fn choice_needs_options() {
        let ok = format!("{BASE}[[save.field]]\nlabel = \"W\"\npath = \"0\"\ntype = \"choice\"\noptions = {{ 3 = \"Stick\", 13 = \"Toy Knife\" }}\n");
        let g = super::parse("t", &ok).unwrap();
        assert_eq!(g.manifest.saves[0].fields[0].options["13"], "Toy Knife");
        let missing = format!("{BASE}[[save.field]]\nlabel = \"W\"\npath = \"0\"\ntype = \"choice\"\n");
        assert!(super::parse("t", &missing).is_err());
        let stray = format!("{BASE}[[save.field]]\nlabel = \"W\"\npath = \"0\"\ntype = \"int\"\noptions = {{ 1 = \"a\" }}\n");
        assert!(super::parse("t", &stray).is_err());
    }

    #[test]
    fn newer_manifest_names_the_version() {
        let text = format!("min_app_version = \"99.0.0\"\nsome_future_field = true\n{BASE}");
        let err = format!("{:#}", super::parse("t", &text).unwrap_err());
        assert!(err.contains("99.0.0"), "{err}");
    }
}

#[cfg(test)]
mod regex_field_tests {
    use super::*;

    fn manifest(pipeline: &str, field: &str) -> String {
        format!("id = \"t\"\nname = \"T\"\n[[save]]\nid = \"s\"\nlabel = \"S\"\npaths = [\"x\"]\npipeline = {pipeline}\n[[save.field]]\nlabel = \"F\"\n{field}\n")
    }

    #[test]
    fn regex_fields_are_validated() {
        let ok = |p: &str, f: &str| parse("t", &manifest(p, f)).map(|_| ()).map_err(|e| format!("{e:#}"));
        ok(r#"["utf8"]"#, r#"regex = '<money>(\d+)</money>'"#).unwrap();
        assert!(ok(r#"["utf8"]"#, r#"regex = '<money>\d+</money>'"#).unwrap_err().contains("capture group"));
        assert!(ok(r#"["utf8"]"#, r#"regex = '(unclosed'"#).unwrap_err().contains("bad regex"));
        assert!(ok(r#"["utf8", "json"]"#, r#"regex = '(x)'"#).unwrap_err().contains("ends in text"));
        assert!(ok(r#"["utf8"]"#, r#"path = "a.b""#).unwrap_err().contains("use `regex`"));
        assert!(ok(r#"["utf8"]"#, "path = \"a\"\nregex = '(x)'").unwrap_err().contains("not both"));
        assert!(ok(r#"["utf8", "json"]"#, "type = \"int\"").unwrap_err().contains("needs `path` or `regex`"));
    }
}
