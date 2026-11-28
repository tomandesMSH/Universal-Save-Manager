//! Game plugins: one TOML manifest per game describing where its saves live,
//! how to decode them and which fields deserve a quick-edit control.
//!
//! Built-in manifests ship inside the binary; anything in
//! `<app data>/plugins/*.toml` or `<app data>/plugins/<dir>/game.toml` is
//! loaded on top and replaces a built-in with the same `id`.

use crate::codec::{Pipeline, StageSpec};
use crate::paths;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const BUILTIN: &[(&str, &str)] = &[
    ("builtin:jsab", include_str!("../../plugins/jsab.toml")),
    ("builtin:brotato", include_str!("../../plugins/brotato.toml")),
    ("builtin:cuphead", include_str!("../../plugins/cuphead.toml")),
    ("builtin:deltarune", include_str!("../../plugins/deltarune.toml")),
    ("builtin:geometry-dash", include_str!("../../plugins/geometry-dash.toml")),
    ("builtin:hollow-knight", include_str!("../../plugins/hollow-knight.toml")),
];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameManifest {
    pub id: String,
    pub name: String,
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
    pub path: String,
    #[serde(rename = "type", default = "default_field_type")]
    pub ty: String,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
}

fn default_field_type() -> String {
    "string".into()
}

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
        pipelines.push(Pipeline::new(&s.pipeline).with_context(|| format!("save `{}`", s.id))?);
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
        for (src, text) in BUILTIN {
            reg.add(src, text);
        }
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
    fn builtins_parse() {
        for (src, text) in super::BUILTIN {
            super::parse(src, text).unwrap_or_else(|e| panic!("{src}: {e:#}"));
        }
    }
}
