//! Reading and writing live save files through their pipelines.
//!
//! JSON crosses the IPC boundary as text, never as parsed JS values: save
//! files hold 64-bit IDs that a JS number would silently round.

use crate::codec::{Data, Pipeline};
use crate::plugin::{FieldDef, Game};
use crate::snapshot::{self, SnapshotInfo};
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct FieldValue {
    #[serde(flatten)]
    pub def: FieldDef,
    /// The field's path or regex; what a `FieldUpdate` names it by.
    pub key: String,
    /// Current value as text; `None` when the path doesn't exist in this file.
    pub value: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct LoadedSave {
    pub path: String,
    pub size: usize,
    pub raw_base64: String,
    /// bytes, text or json
    pub kind: &'static str,
    /// Pretty-printed decoded content (json and text kinds).
    pub text: Option<String>,
    pub decode_error: Option<String>,
    /// Re-encoding the decoded data gives back the exact original bytes.
    pub lossless: Option<bool>,
    pub lossless_note: Option<String>,
    pub fields: Vec<FieldValue>,
    /// The decoded bytes, when the pipeline ends in bytes (a checksum or
    /// cipher stripped): editing these re-encodes the file.
    pub decoded_base64: Option<String>,
}

enum Seg {
    /// An object key, or a list index.
    Key(String),
    /// `[sub.path=value]`: the first list element whose `sub.path` is `value`.
    Select(String, String),
}

fn segments(path: &str) -> Vec<Seg> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        match c {
            '.' => {
                if !cur.is_empty() {
                    out.push(Seg::Key(std::mem::take(&mut cur)));
                }
            }
            '[' => {
                if !cur.is_empty() {
                    out.push(Seg::Key(std::mem::take(&mut cur)));
                }
                let inner: String = chars.by_ref().take_while(|&c| c != ']').collect();
                match inner.split_once('=') {
                    Some((sub, val)) => out.push(Seg::Select(sub.to_string(), val.to_string())),
                    None if !inner.is_empty() => out.push(Seg::Key(inner)),
                    None => {}
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(Seg::Key(cur));
    }
    out
}

fn matches(v: &Value, want: &str) -> bool {
    match v {
        Value::String(s) => s == want,
        Value::Number(_) | Value::Bool(_) => v.to_string() == want,
        _ => false,
    }
}

fn select(a: &[Value], sub: &str, want: &str) -> Option<usize> {
    a.iter().position(|el| get_path(el, sub).is_some_and(|x| matches(x, want)))
}

pub fn get_path<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    segments(path).iter().try_fold(v, |cur, seg| match (cur, seg) {
        (Value::Object(m), Seg::Key(k)) => m.get(k),
        (Value::Array(a), Seg::Key(k)) => k.parse::<usize>().ok().and_then(|i| a.get(i)),
        (Value::Array(a), Seg::Select(sub, want)) => select(a, sub, want).map(|i| &a[i]),
        _ => None,
    })
}

fn get_path_mut<'a>(v: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    segments(path).iter().try_fold(v, |cur, seg| match (cur, seg) {
        (Value::Object(m), Seg::Key(k)) => m.get_mut(k),
        (Value::Array(a), Seg::Key(k)) => k.parse::<usize>().ok().and_then(move |i| a.get_mut(i)),
        (Value::Array(a), Seg::Select(sub, want)) => select(a, sub, want).map(move |i| &mut a[i]),
        _ => None,
    })
}

fn field_text(def: &FieldDef, v: &Value) -> String {
    match v {
        // numbers stored as text (line-based saves write "120 "): show them bare
        Value::String(s) if def.ty != "string" => s.trim().to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Put a parsed field value into its slot in the slot's own form. A number
/// kept as text stays text, with the original padding (`"120 "` -> `"150 "`),
/// so a GameMaker-style save keeps its exact line format.
fn store_field(slot: &mut Value, new: Value) {
    if let Value::String(old) = slot {
        if !new.is_string() {
            let text = match &new {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let lead = &old[..old.len() - old.trim_start().len()];
            let tail = &old[old.trim_end().len()..];
            *slot = Value::String(format!("{lead}{text}{tail}"));
            return;
        }
    }
    *slot = new;
}

fn parse_field(def: &FieldDef, text: &str) -> Result<Value> {
    let t = text.trim();
    let bad = || anyhow!("{}: `{t}` is not a valid {}", def.label, def.ty);
    Ok(match def.ty.as_str() {
        "bool" => match t {
            "true" | "1" => Value::Bool(true),
            "false" | "0" => Value::Bool(false),
            _ => return Err(bad()),
        },
        "int" => {
            let v: Value = serde_json::from_str(t).map_err(|_| bad())?;
            if !(v.is_i64() || v.is_u64()) {
                return Err(bad());
            }
            v
        }
        "float" => {
            let v: Value = serde_json::from_str(t).map_err(|_| bad())?;
            if !v.is_number() {
                return Err(bad());
            }
            v
        }
        "json" => serde_json::from_str(t).map_err(|_| bad())?,
        // option keys are numbers ("13") or text ("normal"); numbers are
        // stored as numbers, and store_field keeps numbers-as-text as text
        "choice" => match serde_json::from_str::<Value>(t) {
            Ok(v) if v.is_number() => v,
            _ => Value::String(t.to_string()),
        },
        _ => Value::String(text.to_string()),
    })
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

pub fn load(game: &Game, save_id: &str, file: &Path) -> Result<LoadedSave> {
    game.owns(save_id, file)?;
    let (save, pipe) = game.save(save_id)?;
    let pipe = &pipe.for_file(file);
    let raw = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let mut out = LoadedSave {
        path: file.display().to_string(),
        size: raw.len(),
        raw_base64: base64::engine::general_purpose::STANDARD.encode(&raw),
        kind: pipe.output_kind(),
        text: None,
        decode_error: None,
        lossless: None,
        lossless_note: None,
        fields: vec![],
        decoded_base64: None,
    };
    if pipe.stages.is_empty() {
        return Ok(out);
    }
    let decoded = match pipe.decode(&raw) {
        Ok(d) => d,
        Err(e) => {
            out.decode_error = Some(format!("{e:#}"));
            return Ok(out);
        }
    };
    match pipe.encode(decoded.data.clone(), Some(&decoded.inputs)) {
        Ok(back) if back == raw => out.lossless = Some(true),
        Ok(back) => {
            out.lossless = Some(false);
            let d = crate::diff::bytes(&raw, &back);
            out.lossless_note = Some(format!(
                "re-encoding changes {} byte(s), size {} → {}",
                d.changed_bytes, d.old_size, d.new_size
            ));
        }
        Err(e) => {
            out.lossless = Some(false);
            out.lossless_note = Some(format!("cannot re-encode: {e:#}"));
        }
    }
    match &decoded.data {
        Data::Value(v) => {
            out.text = Some(pretty(v));
            out.fields = save
                .fields
                .iter()
                .map(|f| FieldValue {
                    def: f.clone(),
                    key: f.key().to_string(),
                    value: get_path(v, &f.path).map(|x| field_text(f, x)),
                })
                .collect();
        }
        Data::Text(t) => {
            out.fields = save
                .fields
                .iter()
                .map(|f| FieldValue {
                    def: f.clone(),
                    key: f.key().to_string(),
                    value: regex_span(f, t).map(|r| field_text(f, &Value::String(t[r].to_string()))),
                })
                .collect();
            out.text = Some(t.clone());
        }
        Data::Bytes(b) => out.decoded_base64 = Some(base64::engine::general_purpose::STANDARD.encode(b)),
    }
    Ok(out)
}

/// Byte range of a regex field's value: its first capture group in the first
/// match.
pub fn regex_span(def: &FieldDef, text: &str) -> Option<std::ops::Range<usize>> {
    let re = def.compiled_regex()?;
    re.captures(text).and_then(|c| c.get(1)).map(|m| m.range())
}

/// Replace a regex field's value in text. The value is written in the old
/// value's padding, and the regex must find exactly the new value in the
/// same place afterwards: `([^<]*)` then refuses a `<` that would break XML.
fn set_regex_field(def: &FieldDef, text: &str, new: &Value) -> Result<String> {
    let span = regex_span(def, text).with_context(|| format!("{} does not exist in this file", def.label))?;
    let mut slot = Value::String(text[span.clone()].to_string());
    store_field(&mut slot, new.clone());
    let Value::String(value) = slot else { unreachable!() };
    let out = format!("{}{value}{}", &text[..span.start], &text[span.end..]);
    match regex_span(def, &out) {
        Some(r) if r.start == span.start && out[r.clone()] == value => Ok(out),
        _ => bail!("{}: `{}` does not fit this field", def.label, value.trim()),
    }
}

#[derive(Debug, Deserialize)]
pub struct FieldUpdate {
    /// The field's key: its path, or its regex for text saves.
    pub path: String,
    pub value: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Edit {
    /// Whole decoded document as text (JSON or plain text).
    Text { text: String },
    /// Quick-edit fields applied on top of the current file.
    Fields { updates: Vec<FieldUpdate> },
    /// Raw file bytes, from the hex editor.
    Raw { base64: String },
    /// Decoded bytes (pipelines that end in bytes), encoded back through
    /// the pipeline so checksums and ciphers are redone.
    Bytes { base64: String },
}

#[derive(Debug, Serialize)]
pub struct WriteResult {
    pub backup: Option<SnapshotInfo>,
    pub bytes_written: usize,
}

/// Equality that treats `1`, `1.0` and `1.00` as the same number: some
/// formats (JSaB) don't keep a number's spelling, only its value.
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            x == y || matches!((x.as_f64(), y.as_f64()), (Some(p), Some(q)) if p == q)
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_value(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| same_value(p, q)))
        }
        _ => a == b,
    }
}

fn decode_current(pipe: &Pipeline, raw: &[u8]) -> Result<crate::codec::Decoded> {
    pipe.decode(raw).context("the file on disk no longer decodes; edit it in the hex view instead")
}

/// Encode an edit, check it decodes back to what was asked for, snapshot the
/// current state, then write.
pub fn write(game: &Game, save_id: &str, file: &Path, edit: Edit) -> Result<WriteResult> {
    game.owns(save_id, file)?;
    let (save, pipe) = game.save(save_id)?;
    let pipe = &pipe.for_file(file);
    let raw = std::fs::read(file)?;

    let (new_bytes, expect) = match edit {
        Edit::Raw { base64 } => {
            let b = base64::engine::general_purpose::STANDARD.decode(base64)?;
            (b, None)
        }
        Edit::Bytes { base64 } => {
            if pipe.stages.is_empty() || pipe.output_kind() != "bytes" {
                bail!("this save does not decode to bytes; use the raw hex view");
            }
            let cur = decode_current(pipe, &raw)?;
            let data = Data::Bytes(base64::engine::general_purpose::STANDARD.decode(base64)?);
            (pipe.encode(data.clone(), Some(&cur.inputs))?, Some(data))
        }
        Edit::Text { text } => {
            if pipe.stages.is_empty() {
                bail!("this save has no pipeline; edit it in the hex view");
            }
            let cur = decode_current(pipe, &raw)?;
            let data = match pipe.output_kind() {
                "json" => Data::Value(serde_json::from_str(&text).context("JSON is not valid")?),
                "text" => Data::Text(text),
                _ => bail!("this save decodes to bytes; edit it in the hex view"),
            };
            (pipe.encode(data.clone(), Some(&cur.inputs))?, Some(data))
        }
        Edit::Fields { updates } => {
            let cur = decode_current(pipe, &raw)?;
            let find = |key: &str| {
                save.fields
                    .iter()
                    .find(|f| f.key() == key)
                    .with_context(|| format!("`{key}` is not a field of this save"))
            };
            let data = match cur.data {
                Data::Value(mut v) => {
                    for u in &updates {
                        let def = find(&u.path)?;
                        let slot = get_path_mut(&mut v, &def.path)
                            .with_context(|| format!("{} does not exist in this file", def.label))?;
                        store_field(slot, parse_field(def, &u.value)?);
                    }
                    Data::Value(v)
                }
                Data::Text(mut t) => {
                    for u in &updates {
                        let def = find(&u.path)?;
                        t = set_regex_field(def, &t, &parse_field(def, &u.value)?)?;
                    }
                    Data::Text(t)
                }
                Data::Bytes(_) => bail!("this save decodes to bytes; it has no fields"),
            };
            (pipe.encode(data.clone(), Some(&cur.inputs))?, Some(data))
        }
    };

    if let Some(expect) = expect {
        let back = pipe.decode(&new_bytes).context("encoded file does not decode again")?;
        let same = match (&back.data, &expect) {
            (Data::Value(a), Data::Value(b)) => same_value(a, b),
            (a, b) => a == b,
        };
        if !same {
            bail!("encoded file decodes to something different; nothing was written");
        }
    }
    if new_bytes == raw {
        return Ok(WriteResult { backup: None, bytes_written: 0 });
    }
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let backup = snapshot::take(game, "pre-edit", &format!("Before editing {name}"))?;
    let tmp = file.with_extension("usm-tmp");
    std::fs::write(&tmp, &new_bytes)?;
    std::fs::rename(&tmp, file).with_context(|| format!("replacing {}", file.display()))?;
    Ok(WriteResult { backup, bytes_written: new_bytes.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_kept_as_text_keep_their_padding() {
        let mut slot = Value::String("120 ".into());
        store_field(&mut slot, serde_json::from_str("150").unwrap());
        assert_eq!(slot, Value::String("150 ".into()));

        let mut plain = serde_json::from_str::<Value>("3").unwrap();
        store_field(&mut plain, serde_json::from_str("4").unwrap());
        assert_eq!(plain.to_string(), "4");

        let def = FieldDef { label: "HP".into(), path: "0".into(), ty: "int".into(), warning: None, group: None, regex: None, options: Default::default() };
        assert_eq!(field_text(&def, &Value::String("120 ".into())), "120");
    }
}

#[cfg(test)]
mod choice_write_tests {
    use super::*;

    #[test]
    fn choice_keeps_line_format() {
        let def = FieldDef {
            label: "Weapon".into(),
            path: "28".into(),
            ty: "choice".into(),
            warning: None,
            group: None,
            regex: None,
            options: [("13".to_string(), "Toy Knife".to_string()), ("52".to_string(), "Real Knife".to_string())].into(),
        };
        let mut slot = Value::String("13 ".into());
        store_field(&mut slot, parse_field(&def, "52").unwrap());
        assert_eq!(slot, Value::String("52 ".into()));
        let mut text = Value::String("normal".into());
        store_field(&mut text, parse_field(&def, "hard").unwrap());
        assert_eq!(text, Value::String("hard".into()));
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn select_by_key() {
        let mut v = json!({"records": [
            {"members": {"name": {"$str": "a"}, "value": 1}},
            {"members": {"name": {"$str": "tickets"}, "value": 50}},
        ], "list": [[1, 2], [3]]});
        let p = "records[members.name.$str=tickets].members.value";
        assert_eq!(get_path(&v, p), Some(&json!(50)));
        *get_path_mut(&mut v, p).unwrap() = json!(99);
        assert_eq!(v["records"][1]["members"]["value"], 99);
        assert_eq!(get_path(&v, "records[members.name.$str=nope].members.value"), None);
        assert_eq!(get_path(&v, "list[1][0]"), Some(&json!(3)));
        assert_eq!(get_path(&v, "records.0.members.value"), Some(&json!(1)));
        assert_eq!(get_path(&v, "records[members.value=1].members.name.$str"), Some(&json!("a")));
    }
}

#[cfg(test)]
mod regex_tests {
    use super::*;

    fn field(regex: &str, ty: &str) -> FieldDef {
        FieldDef {
            label: "F".into(),
            path: String::new(),
            ty: ty.into(),
            warning: None,
            group: None,
            regex: Some(regex.into()),
            options: Default::default(),
        }
    }

    const XML: &str = "<SaveGame><player><name>Ann</name><money>500</money></player><money>9</money></SaveGame>";

    #[test]
    fn reads_and_writes_the_first_match() {
        let money = field(r"<money>(-?\d+)</money>", "int");
        assert_eq!(regex_span(&money, XML).map(|r| &XML[r]), Some("500"));
        let out = set_regex_field(&money, XML, &parse_field(&money, "12345").unwrap()).unwrap();
        assert_eq!(out, XML.replace("<money>500<", "<money>12345<"));
        assert!(out.ends_with("<money>9</money></SaveGame>"), "only the first match changes");
    }

    #[test]
    fn rejects_values_that_break_the_format() {
        let name = field(r"<name>([^<&]*)</name>", "string");
        assert!(set_regex_field(&name, XML, &parse_field(&name, "Bob").unwrap()).unwrap().contains("<name>Bob</name>"));
        assert!(set_regex_field(&name, XML, &parse_field(&name, "a</name><x>").unwrap()).is_err());
        assert!(set_regex_field(&name, XML, &parse_field(&name, "R&D").unwrap()).is_err());
        let missing = field(r"<gold>(\d+)</gold>", "int");
        assert!(set_regex_field(&missing, XML, &Value::from(1)).is_err());
    }

    #[test]
    fn keeps_padding_of_ini_values() {
        let ini = "[General]\r\nVolume=  80 \r\nName=x\r\n";
        let vol = field(r"(?m)^Volume=(.*?)\r?$", "int");
        assert_eq!(field_text(&vol, &Value::String(ini[regex_span(&vol, ini).unwrap()].into())), "80");
        let out = set_regex_field(&vol, ini, &parse_field(&vol, "55").unwrap()).unwrap();
        assert_eq!(out, "[General]\r\nVolume=  55 \r\nName=x\r\n");
    }
}
