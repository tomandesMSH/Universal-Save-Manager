//! Hades `.sav` files (bytes -> json). The file is "SGB1", an adler32 of
//! everything after it, a header (version, timestamp, location, run count,
//! darkness, keys, map names) and the Lua state: an LZ4 block of luabins
//! data. The JSON keeps the header fields and the Lua values; writing packs
//! them again with the same LZ4 settings the game uses and redoes the
//! checksum.
//!
//! Lua tables become JSON objects. String keys stay as they are, number keys
//! are written `#1`, boolean keys `!true` / `!false`, and a string key that
//! starts with `#` or `!` gets one more `!` in front. When the table's array
//! size in the file is not the usual length of the table, it is kept as
//! `"!array": n` so the bytes come back the same.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

const MAGIC: &[u8; 4] = b"SGB1";

fn adler32(b: &[u8]) -> u32 {
    let (mut a, mut s) = (1u32, 0u32);
    for chunk in b.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            s += a;
        }
        a %= 65521;
        s %= 65521;
    }
    s << 16 | a
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.b.len()).context("hades_sav: unexpected end of data")?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(std::str::from_utf8(self.take(n)?).context("hades_sav: text is not UTF-8")?.to_string())
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

/// LZ4 block decoder; the block's size is not stored, so it runs to the end.
fn lz4_decode(src: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(src.len() * 4);
    let mut i = 0;
    let len = |i: &mut usize, mut n: usize| -> Result<usize> {
        if n == 15 {
            loop {
                let b = *src.get(*i).context("hades_sav: LZ4 data is cut short")?;
                *i += 1;
                n += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        Ok(n)
    };
    while i < src.len() {
        let t = src[i];
        i += 1;
        let l = len(&mut i, (t >> 4) as usize)?;
        out.extend_from_slice(src.get(i..i + l).context("hades_sav: LZ4 literals are cut short")?);
        i += l;
        if i >= src.len() {
            break;
        }
        let off = *src.get(i).context("hades_sav: LZ4 data is cut short")? as usize | (*src.get(i + 1).context("hades_sav: LZ4 data is cut short")? as usize) << 8;
        i += 2;
        let m = len(&mut i, (t & 15) as usize)? + 4;
        if off == 0 || off > out.len() {
            bail!("hades_sav: LZ4 match points outside the data");
        }
        if out.len() + m > 1 << 30 {
            bail!("hades_sav: Lua state is too large");
        }
        let start = out.len() - off;
        for k in 0..m {
            let x = out[start + k];
            out.push(x);
        }
    }
    Ok(out)
}

fn number(f: f64) -> Result<Value> {
    if !f.is_finite() {
        bail!("hades_sav: NaN or infinity can't be shown as JSON");
    }
    Ok(serde_json::from_str(&format!("{f:?}"))?)
}

fn key_name(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 && !(f == 0.0 && f.is_sign_negative()) {
        format!("#{}", f as i64)
    } else {
        format!("#{f:?}")
    }
}

fn lua_value(r: &mut Reader, depth: usize) -> Result<Value> {
    if depth > 200 {
        bail!("hades_sav: Lua tables nested too deeply");
    }
    Ok(match r.u8()? {
        b'-' => Value::Null,
        b'0' => Value::Bool(false),
        b'1' => Value::Bool(true),
        b'N' => number(r.f64()?)?,
        b'S' => Value::String(r.string()?),
        b'T' => {
            let array = r.u32()?;
            let hash = r.u32()?;
            let total = array.checked_add(hash).context("hades_sav: table size overflows")?;
            let mut m = Map::new();
            let mut numbers = std::collections::HashSet::new();
            for _ in 0..total {
                let key = match r.u8()? {
                    b'0' => "!false".to_string(),
                    b'1' => "!true".to_string(),
                    b'N' => {
                        let f = r.f64()?;
                        if !f.is_finite() {
                            bail!("hades_sav: a table key is NaN or infinity");
                        }
                        numbers.insert(f.to_bits());
                        key_name(f)
                    }
                    b'S' => {
                        let s = r.string()?;
                        if s.starts_with('#') || s.starts_with('!') {
                            format!("!{s}")
                        } else {
                            s
                        }
                    }
                    other => bail!("hades_sav: table key of type `{}`", other as char),
                };
                let v = lua_value(r, depth + 1)?;
                if m.insert(key.clone(), v).is_some() {
                    bail!("hades_sav: key `{key}` appears twice");
                }
            }
            if array != border(&numbers) {
                m.insert("!array".into(), json!(array));
            }
            Value::Object(m)
        }
        other => bail!("hades_sav: Lua value of type `{}` is not supported", other as char),
    })
}

/// Length of the table as luabins reads it: keys 1..n all present.
fn border(numbers: &std::collections::HashSet<u64>) -> u32 {
    let mut n = 0u32;
    while numbers.contains(&((n + 1) as f64).to_bits()) {
        n += 1;
    }
    n
}

fn write_value(out: &mut Vec<u8>, v: &Value, depth: usize) -> Result<()> {
    if depth > 200 {
        bail!("hades_sav: Lua tables nested too deeply");
    }
    match v {
        Value::Null => out.push(b'-'),
        Value::Bool(b) => out.push(if *b { b'1' } else { b'0' }),
        Value::Number(n) => {
            out.push(b'N');
            let f: f64 = n.to_string().parse().context("hades_sav: not a number")?;
            out.extend_from_slice(&f.to_le_bytes());
        }
        Value::String(s) => {
            out.push(b'S');
            put_str(out, s);
        }
        Value::Object(m) => {
            let mut numbers = std::collections::HashSet::new();
            let mut pairs = vec![];
            let mut array = None;
            for (k, v) in m {
                if k == "!array" {
                    array = Some(v.as_u64().filter(|&n| n <= u32::MAX as u64).context("hades_sav: `!array` must be a whole number")? as u32);
                    continue;
                }
                let mut key = vec![];
                if let Some(n) = k.strip_prefix('#') {
                    let f: f64 = n.parse().with_context(|| format!("hades_sav: `{k}` is not a number key"))?;
                    if !f.is_finite() {
                        bail!("hades_sav: `{k}` is not a number key");
                    }
                    numbers.insert(f.to_bits());
                    key.push(b'N');
                    key.extend_from_slice(&f.to_le_bytes());
                } else if k == "!true" || k == "!false" {
                    key.push(if k == "!true" { b'1' } else { b'0' });
                } else if let Some(s) = k.strip_prefix('!') {
                    if !(s.starts_with('#') || s.starts_with('!')) {
                        bail!("hades_sav: key `{k}` starts with `!` but isn't one the codec knows");
                    }
                    key.push(b'S');
                    put_str(&mut key, s);
                } else {
                    key.push(b'S');
                    put_str(&mut key, k);
                }
                if v.is_null() {
                    bail!("hades_sav: `{k}` is null; leave the key out instead");
                }
                pairs.push((key, v));
            }
            let total = pairs.len() as u32;
            let array = array.unwrap_or_else(|| border(&numbers)).min(total);
            out.push(b'T');
            out.extend_from_slice(&array.to_le_bytes());
            out.extend_from_slice(&(total - array).to_le_bytes());
            for (k, v) in pairs {
                out.extend_from_slice(&k);
                write_value(out, v, depth + 1)?;
            }
        }
        Value::Array(_) => bail!("hades_sav: lists aren't Lua values; use a table with `#1`, `#2` keys"),
    }
    Ok(())
}

pub fn decode(b: &[u8]) -> Result<Value> {
    if b.len() < 8 || &b[..4] != MAGIC {
        bail!("hades_sav: no SGB1 header");
    }
    let stored = u32::from_le_bytes(b[4..8].try_into().unwrap());
    if adler32(&b[8..]) != stored {
        bail!("hades_sav: checksum does not match");
    }
    let mut r = Reader { b, i: 8 };
    let version = r.u32()?;
    let timestamp = r.u64()?;
    let location = r.string()?;
    let runs = r.u32()?;
    let meta_points = r.u32()?;
    let shrine_points = r.u32()?;
    let god_mode = r.u8()?;
    let hell_mode = r.u8()?;
    let n = r.u32()? as usize;
    let mut keys = vec![];
    for _ in 0..n {
        keys.push(Value::String(r.string()?));
    }
    let current_map = r.string()?;
    let next_map = r.string()?;
    let n = r.u32()? as usize;
    let packed = r.take(n)?;
    if r.i != b.len() {
        bail!("hades_sav: {} bytes after the Lua state", b.len() - r.i);
    }
    let raw = lz4_decode(packed)?;
    let mut l = Reader { b: &raw, i: 0 };
    let count = l.u8()?;
    let mut lua = vec![];
    for _ in 0..count {
        lua.push(lua_value(&mut l, 0)?);
    }
    if l.i != raw.len() {
        bail!("hades_sav: {} bytes after the Lua values", raw.len() - l.i);
    }
    Ok(json!({
        "version": version,
        "timestamp": timestamp,
        "location": location,
        "runs": runs,
        "meta_points": meta_points,
        "shrine_points": shrine_points,
        "god_mode": god_mode,
        "hell_mode": hell_mode,
        "keys": keys,
        "current_map": current_map,
        "next_map": next_map,
        "lua": lua,
    }))
}

pub fn encode(v: &Value) -> Result<Vec<u8>> {
    let num = |k: &str| v.get(k).and_then(Value::as_u64).with_context(|| format!("hades_sav: needs a number `{k}`"));
    let u32_ = |k: &str| -> Result<u32> { num(k)?.try_into().with_context(|| format!("hades_sav: `{k}` is too large")) };
    let u8_ = |k: &str| -> Result<u8> { num(k)?.try_into().with_context(|| format!("hades_sav: `{k}` must be 0 to 255")) };
    let text = |k: &str| v.get(k).and_then(Value::as_str).with_context(|| format!("hades_sav: needs a text `{k}`"));
    let mut body = vec![];
    body.extend_from_slice(&u32_("version")?.to_le_bytes());
    body.extend_from_slice(&num("timestamp")?.to_le_bytes());
    put_str(&mut body, text("location")?);
    for k in ["runs", "meta_points", "shrine_points"] {
        body.extend_from_slice(&u32_(k)?.to_le_bytes());
    }
    body.push(u8_("god_mode")?);
    body.push(u8_("hell_mode")?);
    let keys = v.get("keys").and_then(Value::as_array).context("hades_sav: needs a list `keys`")?;
    body.extend_from_slice(&(keys.len() as u32).to_le_bytes());
    for k in keys {
        put_str(&mut body, k.as_str().context("hades_sav: `keys` must hold text")?);
    }
    put_str(&mut body, text("current_map")?);
    put_str(&mut body, text("next_map")?);
    let lua = v.get("lua").and_then(Value::as_array).context("hades_sav: needs a list `lua`")?;
    if lua.len() > 255 {
        bail!("hades_sav: at most 255 Lua values");
    }
    let mut raw = vec![lua.len() as u8];
    for x in lua {
        write_value(&mut raw, x, 0)?;
    }
    let packed = lz4::block::compress(&raw, None, false).context("hades_sav: LZ4 compression failed")?;
    body.extend_from_slice(&(packed.len() as u32).to_le_bytes());
    body.extend_from_slice(&packed);
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&adler32(&body).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "version": 16, "timestamp": 1785512900u64, "location": "Location_Home",
            "runs": 14, "meta_points": 1026, "shrine_points": 0, "god_mode": 0, "hell_mode": 0,
            "keys": ["SpearWeapon"], "current_map": "DeathArea", "next_map": "DeathAreaBedroom",
            "lua": [{
                "GameState": {"Resources": {"MetaPoints": 1026.0, "Gems": 85.0}, "Flags": {"!true": true}},
                "List": {"#1": "a", "#2": "b", "#4": "d"},
                "Sparse": {"#2": 1.5, "!array": 1},
                "!#hash": "kept", "!!bang": false
            }]
        })
    }

    #[test]
    fn roundtrip_and_checksum() {
        let v = sample();
        let b = encode(&v).unwrap();
        assert_eq!(decode(&b).unwrap(), v);
        assert_eq!(encode(&decode(&b).unwrap()).unwrap(), b);
        let mut bad = b.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert!(decode(&bad).is_err());
    }

    #[test]
    fn edits_and_rejects() {
        let mut v = sample();
        v["lua"][0]["GameState"]["Resources"]["Gems"] = json!(9999);
        let back = decode(&encode(&v).unwrap()).unwrap();
        assert_eq!(back["lua"][0]["GameState"]["Resources"]["Gems"].to_string(), "9999.0");
        let mut e = v.clone();
        e["lua"][0]["!oops"] = json!(1);
        assert!(encode(&e).is_err());
        let mut e = v.clone();
        e["lua"][0]["#x"] = json!(1);
        assert!(encode(&e).is_err());
        assert!(decode(b"SGB1\0\0\0\0").is_err());
    }

    #[test]
    fn adler_matches_zlib() {
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }
}
