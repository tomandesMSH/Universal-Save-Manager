//! Defold `sys.save` files (bytes -> json): "HDTB", a u32 version, then a
//! Lua table. Each entry is `[key type][value type][key][value]`: keys are
//! strings (u32 length + bytes) or integers (u32); values are booleans,
//! numbers (f64, aligned to 4 bytes in the file), strings or tables.
//!
//! JSON form: `{"version": n, "table": {...}}`. Integer keys are written
//! `#1`, numbers always have a `.` or an exponent.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

const MAGIC: &[u8; 4] = b"HDTB";

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.b.len()).context("defold_table: unexpected end of data")?;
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
    fn string(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(std::str::from_utf8(self.take(n)?).context("defold_table: string is not UTF-8")?.to_string())
    }
    fn number(&mut self) -> Result<Value> {
        let pad = (4 - self.i % 4) % 4;
        if self.take(pad)?.iter().any(|&x| x != 0) {
            bail!("defold_table: padding before a number is not zero");
        }
        let f = f64::from_le_bytes(self.take(8)?.try_into().unwrap());
        if !f.is_finite() {
            bail!("defold_table: NaN or infinity can't be shown as JSON");
        }
        Ok(serde_json::from_str(&format!("{f:?}"))?)
    }
}

fn table(r: &mut Reader, depth: usize) -> Result<Value> {
    if depth > 64 {
        bail!("defold_table: nested too deeply");
    }
    let n = r.u32()?;
    let mut m = Map::new();
    for _ in 0..n {
        let kt = r.u8()?;
        let vt = r.u8()?;
        let key = match kt {
            3 => format!("#{}", r.u32()?),
            4 => {
                let k = r.string()?;
                if k.starts_with('#') {
                    bail!("defold_table: string key `{k}` would read as a number key");
                }
                k
            }
            other => bail!("defold_table: key type {other} is not supported"),
        };
        let v = match vt {
            1 => match r.u8()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                other => bail!("defold_table: boolean byte {other}"),
            },
            3 => r.number()?,
            4 => Value::String(r.string()?),
            5 => table(r, depth + 1)?,
            other => bail!("defold_table: value type {other} (vector, hash or other userdata) is not supported"),
        };
        if m.insert(key.clone(), v).is_some() {
            bail!("defold_table: key `{key}` appears twice");
        }
    }
    Ok(Value::Object(m))
}

pub fn decode(b: &[u8]) -> Result<Value> {
    if b.len() < 8 || &b[..4] != MAGIC {
        bail!("defold_table: no HDTB header");
    }
    let mut r = Reader { b, i: 4 };
    let version = r.u32()?;
    let t = table(&mut r, 0)?;
    if r.i != b.len() {
        bail!("defold_table: {} bytes after the table", b.len() - r.i);
    }
    Ok(json!({"version": version, "table": t}))
}

fn write_table(out: &mut Vec<u8>, m: &Map<String, Value>) -> Result<()> {
    out.extend_from_slice(&(m.len() as u32).to_le_bytes());
    for (k, v) in m {
        let (kt, key): (u8, Vec<u8>) = match k.strip_prefix('#') {
            Some(n) => (3, n.parse::<u32>().with_context(|| format!("defold_table: `{k}` is not a number key"))?.to_le_bytes().to_vec()),
            None => {
                let mut b = (k.len() as u32).to_le_bytes().to_vec();
                b.extend_from_slice(k.as_bytes());
                (4, b)
            }
        };
        let vt = match v {
            Value::Bool(_) => 1,
            Value::Number(_) => 3,
            Value::String(_) => 4,
            Value::Object(_) => 5,
            other => bail!("defold_table: `{k}` can't be {other}"),
        };
        out.push(kt);
        out.push(vt);
        out.extend_from_slice(&key);
        match v {
            Value::Bool(b) => out.push(*b as u8),
            Value::Number(n) => {
                out.resize(out.len() + (4 - out.len() % 4) % 4, 0);
                let f: f64 = n.to_string().parse().with_context(|| format!("defold_table: `{k}` is not a number"))?;
                out.extend_from_slice(&f.to_le_bytes());
            }
            Value::String(s) => {
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            Value::Object(t) => write_table(out, t)?,
            _ => unreachable!(),
        }
    }
    Ok(())
}

pub fn encode(v: &Value) -> Result<Vec<u8>> {
    let version = v.get("version").and_then(Value::as_u64).context("defold_table: needs a version")?;
    let t = v.get("table").and_then(Value::as_object).context("defold_table: needs a table")?;
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&(version as u32).to_le_bytes());
    write_table(&mut out, t)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_alignment() {
        let v = json!({"version": 4, "table": {
            "settings": {"v_music": 4.0, "mute": true, "language": "English"},
            "progression": {"#1": {"#2": {"conquered": true}}},
            "deaths": 106.0
        }});
        let b = encode(&v).unwrap();
        // every number starts on a 4-byte boundary
        assert_eq!(decode(&b).unwrap(), v);
        let mut e = v.clone();
        e["table"]["deaths"] = json!(7);
        let back = decode(&encode(&e).unwrap()).unwrap();
        assert_eq!(back["table"]["deaths"].to_string(), "7.0");
        e["table"]["#x"] = json!(1);
        assert!(encode(&e).is_err());
        assert!(decode(b"HDTB").is_err());
    }
}
