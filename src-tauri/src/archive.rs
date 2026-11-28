//! Snapshots as portable .zip files.
//!
//! A snapshot stores absolute paths (`C:\Users\ann\AppData\...`), which mean
//! nothing on another PC. An export therefore records each file as the
//! placeholder part of its save's template plus the rest of the path:
//! `{appdata}/StardewValley/Saves` + `Farm_1/Farm_1`. An import expands the
//! placeholders on this PC and accepts only paths the save's own globs match.

use crate::paths;
use crate::plugin::Game;
use crate::snapshot::{self, FileSet, SnapshotInfo};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const INDEX: &str = "usm-export.json";
const FORMAT: u32 = 1;
/// Upper bound on what an import unpacks, so a crafted archive can't fill
/// the disk or memory.
const MAX_TOTAL: u64 = 512 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
struct Index {
    format: u32,
    game_id: String,
    plugin_version: Option<String>,
    snapshot: String,
    label: String,
    kind: String,
    time: i64,
    files: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    /// Name inside the zip.
    entry: String,
    save_id: String,
    /// Template prefix with placeholders, `{appdata}/StardewValley/Saves`.
    base: String,
    /// Path below `base`, `/`-separated.
    rest: String,
}

fn slash(s: &str) -> String {
    s.replace('\\', "/")
}

/// The literal folder part of a template: everything before the last `/`
/// that precedes the first glob character.
fn template_base(template: &str) -> &str {
    let glob_at = template.find(['*', '?', '[']).unwrap_or(template.len());
    match template[..glob_at].rfind('/') {
        Some(i) => &template[..i],
        None => "",
    }
}

fn glob_matches(game: &Game, save_id: &str, path: &str) -> bool {
    let opts = glob::MatchOptions { case_sensitive: !cfg!(windows), require_literal_separator: true, require_literal_leading_dot: false };
    let Ok((save, _)) = game.save(save_id) else { return false };
    save.paths.iter().any(|t| {
        paths::expand(t)
            .ok()
            .and_then(|p| glob::Pattern::new(&slash(&p)).ok())
            .is_some_and(|p| p.matches_with(path, opts))
    })
}

/// Express a real save file path through one of its save's templates.
fn locate(game: &Game, save_id: &str, real: &Path) -> Option<(String, String)> {
    let (save, _) = game.save(save_id).ok()?;
    let real = slash(&real.to_string_lossy());
    for t in &save.paths {
        let base = template_base(t);
        let Ok(expanded) = paths::expand_plain(base) else { continue };
        let expanded = slash(&expanded);
        let Some(head) = real.get(..expanded.len()) else { continue };
        let same = if cfg!(windows) { head.eq_ignore_ascii_case(&expanded) } else { head == expanded };
        if same && real[expanded.len()..].starts_with('/') && glob_matches(game, save_id, &real) {
            return Some((base.to_string(), real[expanded.len() + 1..].to_string()));
        }
    }
    None
}

/// Write a snapshot to `dest` as a .zip. Returns the number of save files.
pub fn export(game: &Game, commit: &str, dest: &Path) -> Result<usize> {
    let id = &game.manifest.id;
    let files = snapshot::files_at(id, commit)?;
    let info = snapshot::list(id, usize::MAX)?
        .into_iter()
        .find(|s| s.id == commit)
        .context("snapshot not found")?;
    let mut entries = vec![];
    for (n, (rp, (real, _))) in files.iter().enumerate() {
        let save_id = rp.split('/').next().unwrap_or_default().to_string();
        let (base, rest) = locate(game, &save_id, real).with_context(|| {
            format!("{} does not match the plugin's save paths any more; it can't be exported", real.display())
        })?;
        entries.push(Entry { entry: format!("files/{n:04}"), save_id, base, rest });
    }
    let index = Index {
        format: FORMAT,
        game_id: id.clone(),
        plugin_version: game.manifest.version.clone(),
        snapshot: info.id.clone(),
        label: info.label.clone(),
        kind: info.kind.clone(),
        time: info.time,
        files: entries,
    };

    let tmp = dest.with_extension("usm-tmp");
    let out = std::fs::File::create(&tmp).with_context(|| format!("creating {}", dest.display()))?;
    let mut zip = zip::ZipWriter::new(out);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(INDEX, opts)?;
    zip.write_all(&serde_json::to_vec_pretty(&index)?)?;
    for (e, (_, (_, bytes))) in index.files.iter().zip(&files) {
        zip.start_file(e.entry.as_str(), opts)?;
        zip.write_all(bytes)?;
    }
    zip.finish()?;
    std::fs::rename(&tmp, dest).with_context(|| format!("writing {}", dest.display()))?;
    Ok(index.files.len())
}

fn safe_rest(rest: &str) -> bool {
    !rest.is_empty()
        && !rest.contains(['\\', ':', '\0'])
        && rest.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// Add an exported .zip as a new snapshot of `game`. Files on disk are not
/// touched: restoring the snapshot is a separate, undoable step. `None` when
/// the archive equals the latest snapshot.
pub fn import(game: &Game, src: &Path) -> Result<Option<SnapshotInfo>> {
    let file = std::fs::File::open(src).with_context(|| format!("opening {}", src.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("not a .zip file")?;
    let index: Index = {
        let mut f = zip.by_name(INDEX).context("not a Universal Save Manager export (no usm-export.json)")?;
        let mut text = String::new();
        f.by_ref().take(4 * 1024 * 1024).read_to_string(&mut text)?;
        serde_json::from_str(&text).context("usm-export.json is not valid")?
    };
    if index.format > FORMAT {
        bail!("this export was made by a newer Universal Save Manager; update the app");
    }
    if index.game_id != game.manifest.id {
        bail!("this export is for `{}`, not {}", index.game_id, game.manifest.name);
    }
    if index.files.is_empty() {
        bail!("the export holds no files");
    }

    let live: Vec<PathBuf> = game.files().into_iter().map(|(_, p)| p).collect();
    let mut files = FileSet::new();
    let mut total = 0u64;
    for e in &index.files {
        if !safe_rest(&e.rest) || !e.base.starts_with('{') {
            bail!("unsafe path in export: {}/{}", e.base, e.rest);
        }
        let base = paths::expand_plain(&e.base).map_err(anyhow::Error::msg)?;
        let local = format!("{}/{}", slash(&base), e.rest);
        if !glob_matches(game, &e.save_id, &local) {
            bail!("{local} is not a `{}` save path of {}", e.save_id, game.manifest.name);
        }
        let mut f = zip.by_name(&e.entry).with_context(|| format!("{} is missing from the export", e.entry))?;
        let mut bytes = vec![];
        f.by_ref().take(MAX_TOTAL - total + 1).read_to_end(&mut bytes)?;
        total += bytes.len() as u64;
        if total > MAX_TOTAL {
            bail!("the export unpacks to more than {} MB", MAX_TOTAL / 1024 / 1024);
        }
        // Use the live file's own spelling when it exists (glob output mixes
        // separators), so an unchanged state dedupes against a snapshot.
        let real = live
            .iter()
            .find(|p| {
                let p = slash(&p.to_string_lossy());
                if cfg!(windows) { p.eq_ignore_ascii_case(&local) } else { p == local }
            })
            .cloned()
            .unwrap_or_else(|| PathBuf::from(local.replace('/', std::path::MAIN_SEPARATOR_STR)));
        let rp = paths::repo_path(&e.save_id, &real);
        if files.insert(rp, (real, bytes)).is_some() {
            bail!("the export lists {local} twice");
        }
    }
    let when = chrono_like(index.time);
    let label = format!("Imported: {} ({when})", index.label);
    snapshot::commit_files(&game.manifest.id, &files, "imported", &label)
}

/// `2026-11-28` from Unix seconds, without pulling in a date crate.
fn chrono_like(t: i64) -> String {
    let days = t.div_euclid(86_400);
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bases_and_rests() {
        assert_eq!(template_base("{appdata}/StardewValley/Saves/*/*_*[0-9]"), "{appdata}/StardewValley/Saves");
        assert_eq!(template_base("{locallow}/Team Cherry/Hollow Knight/user*.dat"), "{locallow}/Team Cherry/Hollow Knight");
        assert_eq!(template_base("{steam_userdata}/*/531510/remote/x"), "{steam_userdata}");
        assert!(safe_rest("Farm_1/Farm_1"));
        for bad in ["", "../x", "a/../b", "a//b", "C:/x", "a\\b", "./a"] {
            assert!(!safe_rest(bad), "{bad}");
        }
    }

    #[test]
    fn dates() {
        assert_eq!(chrono_like(0), "1970-01-01");
        assert_eq!(chrono_like(1_795_824_000), "2026-11-28");
    }
}
