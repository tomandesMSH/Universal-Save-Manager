//! Git-backed snapshots. Each game gets a bare repository at
//! `<app data>/snapshots/<game id>.git`; every snapshot is a commit whose tree
//! holds the save files plus `usm-manifest.json`, which maps each tree path
//! back to the real file on disk. Identical states don't create commits.

use crate::paths;
use crate::plugin::Game;
use anyhow::{bail, Context, Result};
use git2::{Index, IndexEntry, IndexTime, ObjectType, Oid, Repository, Signature, Sort, TreeWalkMode, TreeWalkResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const MANIFEST: &str = "usm-manifest.json";
/// Notes and pins live in git notes, so a snapshot's commit never changes.
pub const NOTES_REF: &str = "refs/notes/usm";

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotInfo {
    pub id: String,
    pub short_id: String,
    pub parent_id: Option<String>,
    pub label: String,
    /// manual, pre-launch, post-session, pre-edit, pre-restore
    pub kind: String,
    /// Unix seconds.
    pub time: i64,
    pub changed: Vec<String>,
    pub note: Option<String>,
    pub pinned: bool,
}

/// What a git note on a snapshot holds.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Meta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pinned: bool,
}

fn read_meta(repo: &Repository, id: Oid) -> Meta {
    repo.find_note(Some(NOTES_REF), id)
        .ok()
        .and_then(|n| n.message().and_then(|m| serde_json::from_str(m).ok()))
        .unwrap_or_default()
}

/// Files of one state: tree path -> (real path, bytes).
pub type FileSet = BTreeMap<String, (PathBuf, Vec<u8>)>;

pub fn repo_dir(game_id: &str) -> PathBuf {
    paths::app_data_dir().join("snapshots").join(format!("{game_id}.git"))
}

fn open(game_id: &str) -> Result<Repository> {
    let dir = repo_dir(game_id);
    if dir.join("HEAD").is_file() {
        Ok(Repository::open_bare(&dir)?)
    } else {
        std::fs::create_dir_all(&dir)?;
        Ok(Repository::init_bare(&dir)?)
    }
}

pub fn live_files(game: &Game) -> Result<FileSet> {
    let mut out = FileSet::new();
    for (save, path) in game.files() {
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        out.insert(paths::repo_path(&save.id, &path), (path, bytes));
    }
    Ok(out)
}

fn entry(path: &str, id: Oid, size: usize) -> IndexEntry {
    IndexEntry {
        ctime: IndexTime::new(0, 0),
        mtime: IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode: 0o100644,
        uid: 0,
        gid: 0,
        file_size: size as u32,
        id,
        flags: path.len().min(0xFFF) as u16,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

/// Commit the current state of the game's save files. Returns `None` when
/// nothing changed since the last snapshot.
pub fn take(game: &Game, kind: &str, label: &str) -> Result<Option<SnapshotInfo>> {
    let files = live_files(game)?;
    if files.is_empty() {
        bail!("no save files found for {}", game.manifest.name);
    }
    commit_files(&game.manifest.id, &files, kind, label)
}

/// Commit a set of files as the next snapshot; `None` when it is identical
/// to the latest one.
pub fn commit_files(game_id: &str, files: &FileSet, kind: &str, label: &str) -> Result<Option<SnapshotInfo>> {
    let repo = open(game_id)?;
    let mut index = Index::new()?;
    let mut manifest = BTreeMap::new();
    for (rp, (real, bytes)) in files {
        let oid = repo.blob(bytes)?;
        index.add(&entry(rp, oid, bytes.len()))?;
        manifest.insert(rp.clone(), real.to_string_lossy().into_owned());
    }
    let m = serde_json::to_vec_pretty(&manifest)?;
    index.add(&entry(MANIFEST, repo.blob(&m)?, m.len()))?;
    let tree_id = index.write_tree_to(&repo)?;

    let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
    if parent.as_ref().is_some_and(|p| p.tree_id() == tree_id) {
        return Ok(None);
    }
    let tree = repo.find_tree(tree_id)?;
    let sig = Signature::now("Universal Save Manager", "usm@localhost")?;
    let message = format!("{label}\n\nUSM-Kind: {kind}\n");
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    let id = repo.commit(Some("HEAD"), &sig, &sig, &message, &tree, &parents)?;
    Ok(Some(info(&repo, id)?))
}

fn info(repo: &Repository, id: Oid) -> Result<SnapshotInfo> {
    let c = repo.find_commit(id)?;
    let msg = c.message().unwrap_or("");
    let kind = msg
        .lines()
        .find_map(|l| l.strip_prefix("USM-Kind: "))
        .unwrap_or("manual")
        .trim()
        .to_string();
    let parent = c.parent(0).ok();
    let parent_tree = parent.as_ref().map(|p| p.tree()).transpose()?;
    let diff = repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&c.tree()?), None)?;
    let changed = diff
        .deltas()
        .filter_map(|d| d.new_file().path().or(d.old_file().path()).map(|p| p.to_string_lossy().into_owned()))
        .filter(|p| p != MANIFEST)
        .collect();
    let meta = read_meta(repo, id);
    let s = id.to_string();
    Ok(SnapshotInfo {
        short_id: s[..8].to_string(),
        id: s,
        parent_id: parent.map(|p| p.id().to_string()),
        label: c.summary().unwrap_or("").to_string(),
        kind,
        time: c.time().seconds(),
        changed,
        note: meta.note,
        pinned: meta.pinned,
    })
}

pub fn list(game_id: &str, limit: usize) -> Result<Vec<SnapshotInfo>> {
    if !repo_dir(game_id).join("HEAD").is_file() {
        return Ok(vec![]);
    }
    let repo = open(game_id)?;
    if repo.head().is_err() {
        return Ok(vec![]);
    }
    let mut walk = repo.revwalk()?;
    walk.push_head()?;
    // topological first: snapshots taken in the same second keep their order
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
    // the newest `limit`, plus pinned snapshots however old they are
    let pinned: std::collections::HashSet<Oid> = match repo.notes(Some(NOTES_REF)) {
        Ok(notes) => notes
            .filter_map(Result::ok)
            .map(|(_, target)| target)
            .filter(|t| read_meta(&repo, *t).pinned)
            .collect(),
        Err(_) => Default::default(),
    };
    let mut out = vec![];
    for (i, id) in walk.enumerate() {
        let id = id?;
        if i < limit || pinned.contains(&id) {
            out.push(info(&repo, id)?);
        }
    }
    Ok(out)
}

/// Set or clear a snapshot's note and pin. An empty note and no pin removes
/// the git note entirely.
pub fn set_meta(game_id: &str, commit: &str, note: Option<&str>, pinned: bool) -> Result<SnapshotInfo> {
    let repo = open(game_id)?;
    let id = Oid::from_str(commit)?;
    repo.find_commit(id).context("snapshot not found")?;
    let meta = Meta { note: note.map(str::trim).filter(|n| !n.is_empty()).map(String::from), pinned };
    let sig = Signature::now("Universal Save Manager", "usm@localhost")?;
    if meta.note.is_none() && !meta.pinned {
        if repo.find_note(Some(NOTES_REF), id).is_ok() {
            repo.note_delete(id, Some(NOTES_REF), &sig, &sig)?;
        }
    } else {
        repo.note(&sig, &sig, Some(NOTES_REF), id, &serde_json::to_string(&meta)?, true)?;
    }
    info(&repo, id)
}

/// Files stored in a snapshot.
pub fn files_at(game_id: &str, commit: &str) -> Result<FileSet> {
    let repo = open(game_id)?;
    let c = repo.find_commit(Oid::from_str(commit)?).context("snapshot not found")?;
    let tree = c.tree()?;
    let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut err = None;
    tree.walk(TreeWalkMode::PreOrder, |root, e| {
        if e.kind() == Some(ObjectType::Blob) {
            let path = format!("{root}{}", e.name().unwrap_or(""));
            match repo.find_blob(e.id()) {
                Ok(b) => {
                    blobs.insert(path, b.content().to_vec());
                }
                Err(x) => {
                    err = Some(x);
                    return TreeWalkResult::Abort;
                }
            }
        }
        TreeWalkResult::Ok
    })?;
    if let Some(e) = err {
        return Err(e.into());
    }
    let manifest: BTreeMap<String, String> = match blobs.remove(MANIFEST) {
        Some(m) => serde_json::from_slice(&m)?,
        None => bail!("snapshot has no {MANIFEST}"),
    };
    Ok(blobs
        .into_iter()
        .filter_map(|(rp, bytes)| manifest.get(&rp).map(|real| (rp, (PathBuf::from(real), bytes))))
        .collect())
}

/// Write a snapshot's files back to disk. The current state is snapshotted
/// first, so a restore can always be undone. Files that exist now but not in
/// the snapshot are left alone.
pub fn restore(game: &Game, commit: &str) -> Result<(Option<SnapshotInfo>, usize)> {
    let files = files_at(&game.manifest.id, commit)?;
    let short = &commit[..commit.len().min(8)];
    let backup = match take(game, "pre-restore", &format!("Before restoring {short}")) {
        Ok(b) => b,
        // Nothing on disk to back up (e.g. saves were deleted): still restore.
        Err(_) if live_files(game).map(|f| f.is_empty()).unwrap_or(false) => None,
        Err(e) => return Err(e),
    };
    for (real, bytes) in files.values() {
        if let Some(dir) = real.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(real, bytes).with_context(|| format!("writing {}", real.display()))?;
    }
    Ok((backup, files.len()))
}
