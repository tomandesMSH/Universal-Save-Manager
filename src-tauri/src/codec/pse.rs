//! "PSE savegame" files (Polda 7 and other games on the same engine).
//!
//! * `pse_savegame` (bytes -> bytes): a 48-byte header ("PSE savegame",
//!   ids, a header size, the plain and the compressed size), then zlib data
//!   whose bytes are XORed with 0x6A once inflated. Encoding keeps the header
//!   and writes the new sizes, compressing at level 9 as the game does.
//! * `pse_entries` (bytes -> json): the plain data, a list of
//!   `[varint size][name\0][value]` entries. A value that is exactly one
//!   varint is shown as a number; anything else as `{"$hex": "..."}`.

use super::Data;
use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use std::io::{Read, Write};

const MAGIC: &[u8; 12] = b"PSE savegame";
const HEADER: usize = 48;
const XOR: u8 = 0x6a;

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize
}

pub fn savegame_decode(b: &[u8]) -> Result<Data> {
    if b.len() < HEADER || &b[..12] != MAGIC {
        bail!("pse_savegame: no \"PSE savegame\" header");
    }
    let (plain, packed) = (u32_at(b, 40), u32_at(b, 44));
    if packed != b.len() - HEADER {
        bail!("pse_savegame: header says {packed} packed bytes, file has {}", b.len() - HEADER);
    }
    let mut out = Vec::with_capacity(plain);
    flate2::read::ZlibDecoder::new(&b[HEADER..]).read_to_end(&mut out).context("pse_savegame: not zlib data")?;
    if out.len() != plain {
        bail!("pse_savegame: header says {plain} bytes, data has {}", out.len());
    }
    out.iter_mut().for_each(|x| *x ^= XOR);
    Ok(Data::Bytes(out))
}

pub fn savegame_encode(plain: &[u8], prev: Option<&[u8]>) -> Result<Data> {
    let mut header = match prev {
        Some(p) if p.len() >= HEADER && &p[..12] == MAGIC => p[..HEADER].to_vec(),
        _ => bail!("pse_savegame: can only rewrite an existing file (its header holds the game's ids)"),
    };
    let xored: Vec<u8> = plain.iter().map(|x| x ^ XOR).collect();
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    e.write_all(&xored)?;
    let packed = e.finish()?;
    header[40..44].copy_from_slice(&(plain.len() as u32).to_le_bytes());
    header[44..48].copy_from_slice(&(packed.len() as u32).to_le_bytes());
    header.extend_from_slice(&packed);
    Ok(Data::Bytes(header))
}

fn read_varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let (mut v, mut shift) = (0u64, 0u32);
    loop {
        let x = *b.get(*i)?;
        *i += 1;
        if shift > 56 {
            return None;
        }
        v |= ((x & 0x7f) as u64) << shift;
        shift += 7;
        if x & 0x80 == 0 {
            return Some(v);
        }
    }
}

fn write_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// The value as a number when it is exactly one varint written the way the
/// game writes it (no extra bytes, no padding).
fn as_number(v: &[u8]) -> Option<u64> {
    let mut i = 0;
    let n = read_varint(v, &mut i)?;
    let mut again = vec![];
    write_varint(&mut again, n);
    (i == v.len() && again == v).then_some(n)
}

pub fn entries_decode(b: &[u8]) -> Result<Value> {
    let mut m = Map::new();
    let mut i = 0;
    while i < b.len() {
        let at = i;
        let n = read_varint(b, &mut i).with_context(|| format!("pse_entries: bad entry size at {at}"))? as usize;
        let body = b.get(i..i + n).with_context(|| format!("pse_entries: entry at {at} runs past the end"))?;
        i += n;
        let z = body.iter().position(|&c| c == 0).with_context(|| format!("pse_entries: entry at {at} has no name"))?;
        let name = String::from_utf8(body[..z].to_vec()).context("pse_entries: a name is not UTF-8")?;
        let value = &body[z + 1..];
        let v = match as_number(value) {
            Some(n) => Value::from(n),
            None => {
                let mut o = Map::new();
                o.insert("$hex".into(), Value::String(value.iter().map(|x| format!("{x:02x}")).collect()));
                Value::Object(o)
            }
        };
        if m.insert(name.clone(), v).is_some() {
            bail!("pse_entries: `{name}` appears twice");
        }
    }
    Ok(Value::Object(m))
}

pub fn entries_encode(v: &Value) -> Result<Vec<u8>> {
    let m = v.as_object().context("pse_entries: expected an object of entries")?;
    let mut out = vec![];
    for (name, val) in m {
        if name.as_bytes().contains(&0) {
            bail!("pse_entries: names can't contain a zero byte");
        }
        let value: Vec<u8> = match val {
            Value::Number(n) => {
                let n = n.as_u64().with_context(|| format!("pse_entries: `{name}` must be a whole number of 0 or more"))?;
                let mut b = vec![];
                write_varint(&mut b, n);
                b
            }
            Value::Object(o) => {
                let h = o.get("$hex").and_then(Value::as_str).with_context(|| format!("pse_entries: `{name}` must be a number or {{\"$hex\": ...}}"))?;
                if h.len() % 2 != 0 {
                    bail!("pse_entries: `{name}` hex has an odd number of digits");
                }
                (0..h.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&h[i..i + 2], 16).with_context(|| format!("pse_entries: `{name}` is not hex")))
                    .collect::<Result<_>>()?
            }
            other => bail!("pse_entries: `{name}` must be a number or {{\"$hex\": ...}}, got {other}"),
        };
        write_varint(&mut out, (name.len() + 1 + value.len()) as u64);
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(&value);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn entries_roundtrip() {
        // CharSpeedCount = 0x32, LangTexts = 00 'cze' 00, WinSizeX = 1635
        let mut b = vec![0x10];
        b.extend(b"CharSpeedCount\0\x32");
        b.push(0x0f);
        b.extend(b"LangTexts\0\0cze\0");
        b.push(0x0b);
        b.extend(b"WinSizeX\0\xe3\x0c");
        let v = entries_decode(&b).unwrap();
        assert_eq!(v, json!({"CharSpeedCount": 0x32, "LangTexts": {"$hex": "00637a6500"}, "WinSizeX": 1635}));
        assert_eq!(entries_encode(&v).unwrap(), b);
        let mut e = v.clone();
        e["WinSizeX"] = json!(20000);
        let back = entries_decode(&entries_encode(&e).unwrap()).unwrap();
        assert_eq!(back["WinSizeX"], 20000);
        e["WinSizeX"] = json!(-1);
        assert!(entries_encode(&e).is_err());
    }

    #[test]
    fn non_canonical_varint_stays_hex() {
        // 0x80 0x00 is zero written in two bytes: keep it as bytes
        let mut b = vec![0x05];
        b.extend(b"ab\0\x80\x00");
        let v = entries_decode(&b).unwrap();
        assert_eq!(v["ab"], json!({"$hex": "8000"}));
        assert_eq!(entries_encode(&v).unwrap(), b);
    }

    #[test]
    fn savegame_roundtrip() {
        let mut header = MAGIC.to_vec();
        header.resize(HEADER, 0);
        let fake = {
            let mut h = header.clone();
            h[40..44].copy_from_slice(&3u32.to_le_bytes());
            h
        };
        let Data::Bytes(file) = savegame_encode(b"abc", Some(&fake)).unwrap() else { unreachable!() };
        let Data::Bytes(plain) = savegame_decode(&file).unwrap() else { unreachable!() };
        assert_eq!(plain, b"abc");
        assert!(savegame_encode(b"abc", None).is_err());
        let mut bad = file.clone();
        bad.push(0);
        assert!(savegame_decode(&bad).is_err());
    }
}
