//! Diffs between two states of a game's saves: structural for anything a
//! pipeline decodes to JSON, byte ranges for everything else.

use crate::codec::Data;
use crate::plugin::Game;
use crate::snapshot::FileSet;
use serde::Serialize;
use serde_json::Value;

const MAX_CHANGES: usize = 2000;
const MAX_RANGES: usize = 200;

#[derive(Debug, Serialize)]
pub struct Change {
    pub path: String,
    /// added, removed, changed
    pub kind: &'static str,
    pub old: Option<String>,
    pub new: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ByteRange {
    pub offset: usize,
    pub old_hex: String,
    pub new_hex: String,
}

#[derive(Debug, Serialize)]
pub struct ByteDiff {
    pub old_size: usize,
    pub new_size: usize,
    pub changed_bytes: usize,
    pub ranges: Vec<ByteRange>,
}

#[derive(Debug, Serialize)]
pub struct FileDiff {
    pub repo_path: String,
    pub real_path: String,
    pub save_id: String,
    pub save_label: String,
    /// added, removed, modified
    pub status: &'static str,
    pub changes: Option<Vec<Change>>,
    pub truncated: bool,
    pub bytes: Option<ByteDiff>,
    /// Why there is no structural diff, if there could have been one.
    pub note: Option<String>,
}

fn show(v: &Value) -> String {
    let s = serde_json::to_string(v).unwrap_or_default();
    if s.chars().count() > 240 {
        format!("{}…", s.chars().take(240).collect::<String>())
    } else {
        s
    }
}

fn join(base: &str, key: &str) -> String {
    if base.is_empty() { key.to_string() } else { format!("{base}.{key}") }
}

fn walk(path: &str, a: &Value, b: &Value, out: &mut Vec<Change>) {
    if out.len() > MAX_CHANGES {
        return;
    }
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, va) in x {
                match y.get(k) {
                    Some(vb) => walk(&join(path, k), va, vb, out),
                    None => out.push(Change { path: join(path, k), kind: "removed", old: Some(show(va)), new: None }),
                }
            }
            for (k, vb) in y {
                if !x.contains_key(k) {
                    out.push(Change { path: join(path, k), kind: "added", old: None, new: Some(show(vb)) });
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            for i in 0..x.len().max(y.len()) {
                let p = format!("{path}[{i}]");
                match (x.get(i), y.get(i)) {
                    (Some(va), Some(vb)) => walk(&p, va, vb, out),
                    (Some(va), None) => out.push(Change { path: p, kind: "removed", old: Some(show(va)), new: None }),
                    (None, Some(vb)) => out.push(Change { path: p, kind: "added", old: None, new: Some(show(vb)) }),
                    (None, None) => {}
                }
            }
        }
        _ if !crate::saves::same_value(a, b) => out.push(Change {
            path: if path.is_empty() { "(root)".into() } else { path.into() },
            kind: "changed",
            old: Some(show(a)),
            new: Some(show(b)),
        }),
        _ => {}
    }
}

pub fn json(a: &Value, b: &Value) -> (Vec<Change>, bool) {
    let mut out = Vec::new();
    walk("", a, b, &mut out);
    let truncated = out.len() > MAX_CHANGES;
    out.truncate(MAX_CHANGES);
    (out, truncated)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

pub fn bytes(a: &[u8], b: &[u8]) -> ByteDiff {
    let n = a.len().max(b.len());
    let differs = |i: usize| a.get(i) != b.get(i);
    let changed_bytes = (0..n).filter(|&i| differs(i)).count();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < n && ranges.len() < MAX_RANGES {
        if !differs(i) {
            i += 1;
            continue;
        }
        let start = i;
        // merge runs separated by fewer than 4 equal bytes, cap at 32 bytes
        let mut end = i + 1;
        while end < n && end - start < 32 {
            if differs(end) {
                end += 1;
            } else if (end..(end + 4).min(n)).any(differs) {
                end += 1;
            } else {
                break;
            }
        }
        let slice = |v: &[u8]| hex(&v[start.min(v.len())..end.min(v.len())]);
        ranges.push(ByteRange { offset: start, old_hex: slice(a), new_hex: slice(b) });
        i = end;
    }
    ByteDiff { old_size: a.len(), new_size: b.len(), changed_bytes, ranges }
}

pub fn sets(game: &Game, old: &FileSet, new: &FileSet) -> Vec<FileDiff> {
    let mut keys: Vec<&String> = old.keys().chain(new.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut out = Vec::new();
    for rp in keys {
        let a = old.get(rp);
        let b = new.get(rp);
        if let (Some((_, x)), Some((_, y))) = (a, b) {
            if x == y {
                continue;
            }
        }
        let save_id = rp.split('/').next().unwrap_or("").to_string();
        let save = game.save(&save_id).ok();
        let real_path = a.or(b).map(|(p, _)| p.display().to_string()).unwrap_or_default();
        let empty = Vec::new();
        let xa = a.map(|(_, x)| x).unwrap_or(&empty);
        let xb = b.map(|(_, x)| x).unwrap_or(&empty);
        let status = match (a, b) {
            (None, _) => "added",
            (_, None) => "removed",
            _ => "modified",
        };

        let mut d = FileDiff {
            repo_path: rp.clone(),
            real_path,
            save_label: save.map(|(s, _)| s.label.clone()).unwrap_or_else(|| save_id.clone()),
            save_id,
            status,
            changes: None,
            truncated: false,
            bytes: None,
            note: None,
        };
        if let Some((_, pipe)) = save.filter(|(_, p)| p.output_kind() == "json") {
            let pipe = &pipe.for_file(std::path::Path::new(&d.real_path));
            let dec = |x: &[u8]| -> Result<Value, String> {
                if x.is_empty() {
                    return Ok(Value::Null);
                }
                match pipe.decode(x).map_err(|e| format!("{e:#}"))?.data {
                    Data::Value(v) => Ok(v),
                    _ => Err("pipeline did not produce JSON".into()),
                }
            };
            match (dec(xa), dec(xb)) {
                (Ok(va), Ok(vb)) => {
                    let (c, t) = json(&va, &vb);
                    d.changes = Some(c);
                    d.truncated = t;
                }
                (Err(e), _) | (_, Err(e)) => d.note = Some(format!("could not decode: {e}")),
            }
        }
        if d.changes.is_none() {
            d.bytes = Some(bytes(xa, xb));
        }
        out.push(d);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_paths() {
        let a = serde_json::json!({"a": {"b": 1, "c": [1, 2]}, "gone": true});
        let b = serde_json::json!({"a": {"b": 2, "c": [1, 2, 3]}, "new": "x"});
        let (c, _) = json(&a, &b);
        let got: Vec<_> = c.iter().map(|c| (c.path.as_str(), c.kind)).collect();
        assert_eq!(got, [("a.b", "changed"), ("a.c[2]", "added"), ("gone", "removed"), ("new", "added")]);
    }

    #[test]
    fn byte_ranges_merge() {
        let d = bytes(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9], &[0, 9, 2, 9, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(d.changed_bytes, 3);
        assert_eq!(d.ranges.len(), 2);
        assert_eq!(d.ranges[0].offset, 1);
        assert_eq!(d.ranges[0].old_hex, "01 02 03");
        assert_eq!(d.ranges[1].offset, 10);
    }
}
