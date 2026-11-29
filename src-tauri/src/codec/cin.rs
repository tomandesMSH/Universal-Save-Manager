//! Forager `.cin` saves (bytes -> json).
//!
//! A `cndr` container: version, a table of chunks (4-byte tag, size,
//! offset), then the chunks, some zlib-compressed. The `KEY` chunk lists key
//! names and their types; every other chunk is a record of `[u16 key][value]`
//! entries. Types are GameMaker's buffer types (1 u8, 2 s8, 3 u16, 4 s16,
//! 5 u32, 6 s32, 7 f16, 8 f32, 9 f64, 10 bool, 11 string, 12 u64) plus the
//! game's own: 16 a typed array, 17 a list of records, 18 an item name,
//! 19 a bitset.
//!
//! JSON form: `{"version", "chunks": [{"tag", "zlib", "keys": [[name, type]]}
//! or {"tag", "zlib", "data": {name: value}}]}`. Arrays are
//! `{"type": n, "items": [...]}`, bitsets a string of 0 and 1, floats always
//! have a `.` or an exponent. A name that appears twice in the key table is
//! written `name#id`.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{Read, Write};

const MAGIC: &[u8; 4] = b"cndr";

struct Keys {
    list: Vec<(String, u8)>,
    /// JSON name of each key (with `#id` when the name is not unique).
    shown: Vec<String>,
    by_shown: HashMap<String, (u16, u8)>,
}

impl Keys {
    fn new(list: Vec<(String, u8)>) -> Self {
        let mut count: HashMap<&str, usize> = HashMap::new();
        for (n, _) in &list {
            *count.entry(n).or_default() += 1;
        }
        let shown: Vec<String> = list
            .iter()
            .enumerate()
            .map(|(i, (n, _))| if count[n.as_str()] > 1 { format!("{n}#{i}") } else { n.clone() })
            .collect();
        let by_shown = shown.iter().enumerate().map(|(i, s)| (s.clone(), (i as u16, list[i].1))).collect();
        Keys { list, shown, by_shown }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.b.len()).context("forager_cin: unexpected end of data")?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn cstr(&mut self) -> Result<String> {
        let z = self.b[self.i..].iter().position(|&c| c == 0).context("forager_cin: unterminated string")?;
        let s = std::str::from_utf8(&self.b[self.i..self.i + z]).context("forager_cin: string is not UTF-8")?.to_string();
        self.i += z + 1;
        Ok(s)
    }
}

fn float(f: f64, single: bool) -> Result<Value> {
    if !f.is_finite() {
        bail!("forager_cin: NaN or infinity can't be shown as JSON");
    }
    let t = if single { format!("{:?}", f as f32) } else { format!("{f:?}") };
    Ok(serde_json::from_str(&t)?)
}

fn half_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let frac = (h & 0x3ff) as f32;
    sign * match exp {
        0 => frac * 2f32.powi(-24),
        31 => f32::INFINITY,
        e => (1.0 + frac / 1024.0) * 2f32.powi(e - 15),
    }
}

fn f32_to_half(f: f32) -> Option<u16> {
    (0u16..=u16::MAX).find(|&h| (h >> 10) & 0x1f != 31 && half_to_f32(h) == f && (f != 0.0 || (h & 0x8000 != 0) == f.is_sign_negative()))
}

fn read_value(r: &mut Reader, t: u8, keys: &Keys, depth: usize) -> Result<Value> {
    if depth > 64 {
        bail!("forager_cin: nested too deeply");
    }
    let le = |s: &[u8]| -> [u8; 8] {
        let mut a = [0u8; 8];
        a[..s.len()].copy_from_slice(s);
        a
    };
    Ok(match t {
        1 => Value::from(r.u8()?),
        2 => Value::from(r.u8()? as i8),
        3 => Value::from(r.u16()?),
        4 => Value::from(r.u16()? as i16),
        5 => Value::from(r.u32()?),
        6 => Value::from(r.u32()? as i32),
        7 => float(half_to_f32(r.u16()?) as f64, true)?,
        8 => float(f32::from_le_bytes(r.take(4)?.try_into().unwrap()) as f64, true)?,
        9 => float(f64::from_le_bytes(r.take(8)?.try_into().unwrap()), false)?,
        10 => match r.u8()? {
            0 => Value::Bool(false),
            1 => Value::Bool(true),
            n => Value::from(n),
        },
        11 | 18 => Value::String(r.cstr()?),
        12 => Value::from(u64::from_le_bytes(le(r.take(8)?))),
        16 => {
            let et = r.u8()?;
            let n = r.u16()?;
            let items = (0..n).map(|_| read_value(r, et, keys, depth + 1)).collect::<Result<Vec<_>>>()?;
            json!({"type": et, "items": items})
        }
        17 => {
            let n = r.u16()?;
            let mut out = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let fields = r.u8()?;
                out.push(read_fields(r, keys, Some(fields as usize), depth + 1)?);
            }
            Value::Array(out)
        }
        19 => {
            let n = r.u16()? as usize;
            let bytes = r.take(n.div_ceil(8))?;
            Value::String((0..n).map(|i| if bytes[i / 8] >> (i % 8) & 1 == 1 { '1' } else { '0' }).collect())
        }
        other => bail!("forager_cin: value type {other} is not supported"),
    })
}

/// `count` fields, or to the end of the data when `None`.
fn read_fields(r: &mut Reader, keys: &Keys, count: Option<usize>, depth: usize) -> Result<Value> {
    let mut m = Map::new();
    let mut n = 0;
    while count.map_or(r.i < r.b.len(), |c| n < c) {
        let k = r.u16()? as usize;
        let (_, t) = *keys.list.get(k).with_context(|| format!("forager_cin: unknown key {k}"))?;
        let name = keys.shown[k].clone();
        let v = read_value(r, t, keys, depth)?;
        if m.insert(name.clone(), v).is_some() {
            bail!("forager_cin: `{name}` appears twice in one record");
        }
        n += 1;
    }
    Ok(Value::Object(m))
}

fn inflate(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < 2 || raw[0] != 0x78 {
        return None;
    }
    let mut out = vec![];
    flate2::read::ZlibDecoder::new(raw).read_to_end(&mut out).ok()?;
    Some(out)
}

fn deflate(b: &[u8]) -> Result<Vec<u8>> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
    e.write_all(b)?;
    Ok(e.finish()?)
}

fn tag_text(t: &[u8]) -> String {
    t.iter().map(|&c| c as char).collect()
}

fn tag_bytes(s: &str) -> Result<[u8; 4]> {
    let v: Vec<u8> = s.chars().map(|c| u8::try_from(c as u32).map_err(|_| anyhow!("forager_cin: bad tag `{s}`"))).collect::<Result<_>>()?;
    v.try_into().map_err(|_| anyhow!("forager_cin: a tag is 4 characters, got `{s}`"))
}

pub fn decode(b: &[u8]) -> Result<Value> {
    if b.len() < 10 || &b[..4] != MAGIC {
        bail!("forager_cin: no cndr header");
    }
    let mut r = Reader { b, i: 4 };
    let version = r.u16()?;
    let n = r.u32()? as usize;
    let mut table = vec![];
    for _ in 0..n {
        let tag = r.take(4)?.to_vec();
        let size = r.u32()? as usize;
        let off = r.u32()? as usize;
        table.push((tag, size, off));
    }
    // chunks must follow the table back to back, or rewriting would move them
    let mut expect = r.i;
    let mut keys: Option<Keys> = None;
    let mut chunks = vec![];
    for (tag, size, off) in table {
        if off != expect {
            bail!("forager_cin: chunk {} is not where the next one should start", tag_text(&tag));
        }
        let raw = b.get(off..off + size).context("forager_cin: chunk runs past the end")?;
        expect = off + size;
        let (data, zlib) = match inflate(raw) {
            Some(d) => (d, true),
            None => (raw.to_vec(), false),
        };
        let mut c = Map::new();
        c.insert("tag".into(), Value::String(tag_text(&tag)));
        c.insert("zlib".into(), Value::Bool(zlib));
        if &tag[..3] == b"KEY" {
            let mut kr = Reader { b: &data, i: 0 };
            let count = kr.u32()?;
            let list = (0..count).map(|_| Ok((kr.cstr()?, kr.u8()?))).collect::<Result<Vec<_>>>()?;
            if kr.i != data.len() {
                bail!("forager_cin: extra bytes after the key table");
            }
            c.insert("keys".into(), Value::Array(list.iter().map(|(n, t)| json!([n, t])).collect()));
            keys = Some(Keys::new(list));
        } else {
            let k = keys.as_ref().context("forager_cin: a record comes before the key table")?;
            let mut rr = Reader { b: &data, i: 0 };
            c.insert("data".into(), read_fields(&mut rr, k, None, 0)?);
        }
        chunks.push(Value::Object(c));
    }
    if expect != b.len() {
        bail!("forager_cin: {} bytes after the last chunk", b.len() - expect);
    }
    Ok(json!({"version": version, "chunks": chunks}))
}

fn number_text(v: &Value) -> Result<String> {
    match v {
        Value::Number(n) => Ok(n.to_string()),
        other => bail!("forager_cin: expected a number, got {other}"),
    }
}

fn write_value(out: &mut Vec<u8>, t: u8, v: &Value, keys: &Keys) -> Result<()> {
    macro_rules! int {
        ($ty:ty) => {{
            let s = number_text(v)?;
            let x: $ty = s.parse().with_context(|| format!("forager_cin: `{s}` doesn't fit type {t}"))?;
            out.extend_from_slice(&x.to_le_bytes());
        }};
    }
    match t {
        1 => int!(u8),
        2 => int!(i8),
        3 => int!(u16),
        4 => int!(i16),
        5 => int!(u32),
        6 => int!(i32),
        12 => int!(u64),
        7 => {
            let f: f32 = number_text(v)?.parse()?;
            let h = f32_to_half(f).with_context(|| format!("forager_cin: {f} is not a 16-bit float"))?;
            out.extend_from_slice(&h.to_le_bytes());
        }
        8 => int!(f32),
        9 => int!(f64),
        10 => match v {
            Value::Bool(b) => out.push(*b as u8),
            _ => int!(u8),
        },
        11 | 18 => {
            let s = v.as_str().context("forager_cin: expected text")?;
            if s.contains('\0') {
                bail!("forager_cin: text can't contain a zero character");
            }
            out.extend_from_slice(s.as_bytes());
            out.push(0);
        }
        16 => {
            let o = v.as_object().context("forager_cin: an array is {\"type\", \"items\"}")?;
            let et = o.get("type").and_then(Value::as_u64).context("forager_cin: array needs a type")? as u8;
            let items = o.get("items").and_then(Value::as_array).context("forager_cin: array needs items")?;
            out.push(et);
            out.extend_from_slice(&u16::try_from(items.len()).context("forager_cin: array too long")?.to_le_bytes());
            for x in items {
                write_value(out, et, x, keys)?;
            }
        }
        17 => {
            let list = v.as_array().context("forager_cin: expected a list of records")?;
            out.extend_from_slice(&u16::try_from(list.len()).context("forager_cin: list too long")?.to_le_bytes());
            for rec in list {
                let m = rec.as_object().context("forager_cin: a record is an object")?;
                out.push(u8::try_from(m.len()).context("forager_cin: record has too many fields")?);
                write_fields(out, m, keys)?;
            }
        }
        19 => {
            let s = v.as_str().context("forager_cin: a bitset is a string of 0 and 1")?;
            out.extend_from_slice(&u16::try_from(s.len()).context("forager_cin: bitset too long")?.to_le_bytes());
            let mut bytes = vec![0u8; s.len().div_ceil(8)];
            for (i, c) in s.chars().enumerate() {
                match c {
                    '1' => bytes[i / 8] |= 1 << (i % 8),
                    '0' => {}
                    _ => bail!("forager_cin: a bitset is a string of 0 and 1"),
                }
            }
            out.extend_from_slice(&bytes);
        }
        other => bail!("forager_cin: value type {other} is not supported"),
    }
    Ok(())
}

fn write_fields(out: &mut Vec<u8>, m: &Map<String, Value>, keys: &Keys) -> Result<()> {
    for (name, v) in m {
        let &(id, t) = keys.by_shown.get(name).with_context(|| format!("forager_cin: `{name}` is not in the key table"))?;
        out.extend_from_slice(&id.to_le_bytes());
        write_value(out, t, v, keys)?;
    }
    Ok(())
}

pub fn encode(v: &Value) -> Result<Vec<u8>> {
    let version = v.get("version").and_then(Value::as_u64).context("forager_cin: needs a version")? as u16;
    let chunks = v.get("chunks").and_then(Value::as_array).context("forager_cin: needs chunks")?;
    let mut keys: Option<Keys> = None;
    let mut bodies = vec![];
    for c in chunks {
        let tag = tag_bytes(c.get("tag").and_then(Value::as_str).context("forager_cin: chunk needs a tag")?)?;
        let zlib = c.get("zlib").and_then(Value::as_bool).unwrap_or(false);
        let mut data = vec![];
        if let Some(list) = c.get("keys") {
            let list = list.as_array().context("forager_cin: keys must be a list")?;
            let parsed = list
                .iter()
                .map(|k| {
                    let n = k.get(0).and_then(Value::as_str).context("forager_cin: a key is [name, type]")?;
                    let t = k.get(1).and_then(Value::as_u64).context("forager_cin: a key is [name, type]")?;
                    Ok((n.to_string(), t as u8))
                })
                .collect::<Result<Vec<_>>>()?;
            data.extend_from_slice(&(parsed.len() as u32).to_le_bytes());
            for (n, t) in &parsed {
                data.extend_from_slice(n.as_bytes());
                data.push(0);
                data.push(*t);
            }
            keys = Some(Keys::new(parsed));
        } else {
            let m = c.get("data").and_then(Value::as_object).context("forager_cin: chunk needs keys or data")?;
            write_fields(&mut data, m, keys.as_ref().context("forager_cin: a record comes before the key table")?)?;
        }
        bodies.push((tag, if zlib { deflate(&data)? } else { data }));
    }
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&(bodies.len() as u32).to_le_bytes());
    let mut off = out.len() + 12 * bodies.len();
    for (tag, body) in &bodies {
        out.extend_from_slice(tag);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(off as u32).to_le_bytes());
        off += body.len();
    }
    for (_, body) in bodies {
        out.extend_from_slice(&body);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({"version": 3, "chunks": [
            {"tag": "KEY\u{d3}", "zlib": true, "keys": [["Coins", 11], ["HP", 1], ["Pos", 16], ["Speed", 8], ["Gear", 17], ["Feats", 19], ["Toolbar", 16], ["Toolbar", 10], ["Item", 18], ["Half", 7]]},
            {"tag": "INFO", "zlib": false, "data": {"Coins": "6310.75"}},
            {"tag": "GLO\u{c2}", "zlib": true, "data": {
                "HP": 11, "Pos": {"type": 8, "items": [1.5, -2.25]}, "Speed": 0.165,
                "Gear": [{"Item": "Forager.pickaxe", "Toolbar#7": true}, {}],
                "Feats": "1011001", "Toolbar#6": {"type": 18, "items": ["a", "b"]}, "Half": 0.5
            }},
            {"tag": "MOD\u{d3}", "zlib": false, "data": {}}
        ]})
    }

    #[test]
    fn roundtrip() {
        let file = encode(&sample()).unwrap();
        let back = decode(&file).unwrap();
        assert_eq!(back, sample());
        assert_eq!(encode(&back).unwrap(), file);
    }

    #[test]
    fn rejects_bad_values() {
        let mut v = sample();
        v["chunks"][2]["data"]["HP"] = json!(300);
        assert!(encode(&v).is_err());
        let mut v = sample();
        v["chunks"][2]["data"]["Nope"] = json!(1);
        assert!(encode(&v).is_err());
        let mut v = sample();
        v["chunks"][2]["data"]["Feats"] = json!("10x");
        assert!(encode(&v).is_err());
        assert!(decode(b"nope").is_err());
    }
}
