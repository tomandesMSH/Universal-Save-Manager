//! Flash / AIR local SharedObject files (`.sol`): a `TCSO` header with the
//! object's name and AMF version, then name and value pairs in AMF0 or AMF3.
//!
//! JSON form: `{"name", "amf": 0 or 3, "data": {...}}`. AMF3 values are as in
//! the `amf3` stage. AMF0 values: numbers are always doubles (written with
//! `.`), strings, booleans, null, anonymous objects as JSON objects, strict
//! arrays as JSON arrays; the rest are one-key objects: `{"$undefined"}`,
//! `{"$ref": n}`, `{"$EcmaArray": {"count", "items"}}`, `{"$Date": {"ms",
//! "tz"}}`, `{"$Object": {"class", "members"}}` and `{"$Xml": text}`.

use super::amf3;
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

const TAGS: &[&str] = &["$undefined", "$ref", "$EcmaArray", "$Date", "$Object", "$Xml"];

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.b.len()).context("sol: unexpected end of data")?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn str_n(&mut self, n: usize) -> Result<String> {
        Ok(std::str::from_utf8(self.take(n)?).context("sol: string is not UTF-8")?.to_string())
    }
    fn short_str(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        self.str_n(n)
    }
}

fn tagged(name: &str, v: Value) -> Value {
    let mut m = Map::new();
    m.insert(name.into(), v);
    Value::Object(m)
}

/// Pairs up to the empty-name `0x09` end marker.
fn read_members(r: &mut Reader, depth: usize) -> Result<Map<String, Value>> {
    let mut m = Map::new();
    loop {
        let k = r.short_str()?;
        if k.is_empty() && r.b.get(r.i) == Some(&0x09) {
            r.i += 1;
            return Ok(m);
        }
        let v = read0(r, depth + 1)?;
        if m.insert(k.clone(), v).is_some() {
            bail!("sol: `{k}` appears twice");
        }
    }
}

fn read0(r: &mut Reader, depth: usize) -> Result<Value> {
    if depth > 512 {
        bail!("sol: nested too deeply");
    }
    Ok(match r.u8()? {
        0x00 => amf3::float_json(r.f64()?)?,
        0x01 => Value::Bool(r.u8()? != 0),
        0x02 => Value::String(r.short_str()?),
        0x03 => {
            let m = read_members(r, depth)?;
            if m.len() == 1 && TAGS.contains(&m.keys().next().unwrap().as_str()) {
                bail!("sol: object key `{}` clashes with a tag", m.keys().next().unwrap());
            }
            Value::Object(m)
        }
        0x05 => Value::Null,
        0x06 => tagged("$undefined", Value::Null),
        0x07 => tagged("$ref", Value::from(r.u16()?)),
        0x08 => {
            let count = r.u32()?;
            let items = read_members(r, depth)?;
            tagged("$EcmaArray", json!({ "count": count, "items": items }))
        }
        0x0a => {
            let n = r.u32()? as usize;
            let mut a = Vec::with_capacity(n.min(1 << 16));
            for _ in 0..n {
                a.push(read0(r, depth + 1)?);
            }
            Value::Array(a)
        }
        0x0b => {
            let ms = amf3::float_json(r.f64()?)?;
            let tz = r.u16()? as i16;
            tagged("$Date", json!({ "ms": ms, "tz": tz }))
        }
        0x0c => {
            let n = r.u32()? as usize;
            let s = r.str_n(n)?;
            if s.len() <= 0xffff {
                bail!("sol: short string stored as long string");
            }
            Value::String(s)
        }
        0x0f => {
            let n = r.u32()? as usize;
            tagged("$Xml", Value::String(r.str_n(n)?))
        }
        0x10 => {
            let class = r.short_str()?;
            let members = read_members(r, depth)?;
            tagged("$Object", json!({ "class": class, "members": members }))
        }
        m => bail!("sol: AMF0 type 0x{m:02x} is not supported"),
    })
}

fn f64_of(v: &Value) -> Result<f64> {
    v.as_f64().with_context(|| format!("sol: expected a number, got {v}"))
}

fn short(out: &mut Vec<u8>, s: &str) -> Result<()> {
    let n: u16 = s.len().try_into().map_err(|_| anyhow::anyhow!("sol: name `{s}` is too long"))?;
    out.extend(n.to_be_bytes());
    out.extend(s.as_bytes());
    Ok(())
}

fn write_members(out: &mut Vec<u8>, m: &Map<String, Value>) -> Result<()> {
    for (k, v) in m {
        short(out, k)?;
        write0(out, v)?;
    }
    out.extend([0, 0, 0x09]);
    Ok(())
}

fn write0(out: &mut Vec<u8>, v: &Value) -> Result<()> {
    match v {
        Value::Number(_) => {
            out.push(0x00);
            out.extend(f64_of(v)?.to_be_bytes());
        }
        Value::Bool(b) => out.extend([0x01, *b as u8]),
        Value::String(s) if s.len() <= 0xffff => {
            out.push(0x02);
            short(out, s)?;
        }
        Value::String(s) => {
            out.push(0x0c);
            out.extend((s.len() as u32).to_be_bytes());
            out.extend(s.as_bytes());
        }
        Value::Null => out.push(0x05),
        Value::Array(a) => {
            out.push(0x0a);
            out.extend((a.len() as u32).to_be_bytes());
            for x in a {
                write0(out, x)?;
            }
        }
        Value::Object(m) if m.len() == 1 && TAGS.contains(&m.keys().next().unwrap().as_str()) => {
            let (tag, inner) = m.iter().next().unwrap();
            match tag.as_str() {
                "$undefined" => out.push(0x06),
                "$ref" => {
                    let n = inner.as_u64().filter(|&n| n <= 0xffff).context("sol: $ref must be 0 to 65535")?;
                    out.push(0x07);
                    out.extend((n as u16).to_be_bytes());
                }
                "$EcmaArray" => {
                    let count = inner.get("count").and_then(Value::as_u64).context("sol: $EcmaArray needs count")?;
                    let items = inner.get("items").and_then(Value::as_object).context("sol: $EcmaArray needs items")?;
                    out.push(0x08);
                    out.extend((count as u32).to_be_bytes());
                    write_members(out, items)?;
                }
                "$Date" => {
                    let ms = f64_of(inner.get("ms").context("sol: $Date needs ms")?)?;
                    let tz = inner.get("tz").and_then(Value::as_i64).unwrap_or(0) as i16;
                    out.push(0x0b);
                    out.extend(ms.to_be_bytes());
                    out.extend(tz.to_be_bytes());
                }
                "$Object" => {
                    let class = inner.get("class").and_then(Value::as_str).context("sol: $Object needs class")?;
                    let members = inner.get("members").and_then(Value::as_object).context("sol: $Object needs members")?;
                    out.push(0x10);
                    short(out, class)?;
                    write_members(out, members)?;
                }
                "$Xml" => {
                    let s = inner.as_str().context("sol: $Xml must be text")?;
                    out.push(0x0f);
                    out.extend((s.len() as u32).to_be_bytes());
                    out.extend(s.as_bytes());
                }
                _ => unreachable!(),
            }
        }
        Value::Object(m) => {
            out.push(0x03);
            write_members(out, m)?;
        }
    }
    Ok(())
}

pub fn decode(b: &[u8]) -> Result<Value> {
    let mut r = Reader { b, i: 0 };
    if r.u16()? != 0x00bf {
        bail!("not a SharedObject (.sol) file");
    }
    let len = r.u32()? as usize;
    if len != b.len() - 6 {
        bail!("sol: header says {len} bytes, file has {}", b.len() - 6);
    }
    if r.take(4)? != b"TCSO" || r.take(6)? != [0, 4, 0, 0, 0, 0] {
        bail!("sol: unexpected header");
    }
    let name = r.short_str()?;
    let amf = r.u32()?;
    let data = match amf {
        0 => {
            let mut m = Map::new();
            while r.i < b.len() {
                let k = r.short_str()?;
                let v = read0(&mut r, 0)?;
                if r.u8()? != 0 {
                    bail!("sol: missing zero byte after `{k}`");
                }
                if m.insert(k.clone(), v).is_some() {
                    bail!("sol: `{k}` appears twice");
                }
            }
            m
        }
        3 => amf3::decode_pairs(&b[r.i..])?,
        v => bail!("sol: unknown AMF version {v}"),
    };
    Ok(json!({ "name": name, "amf": amf, "data": data }))
}

pub fn encode(v: &Value) -> Result<Vec<u8>> {
    let name = v.get("name").and_then(Value::as_str).context("sol: missing name")?;
    let amf = v.get("amf").and_then(Value::as_u64).context("sol: missing amf")?;
    let data = v.get("data").and_then(Value::as_object).context("sol: data must be an object")?;
    let mut body = b"TCSO\0\x04\0\0\0\0".to_vec();
    short(&mut body, name)?;
    body.extend((amf as u32).to_be_bytes());
    match amf {
        0 => {
            for (k, x) in data {
                short(&mut body, k)?;
                write0(&mut body, x)?;
                body.push(0);
            }
        }
        3 => body.extend(amf3::encode_pairs(data)?),
        _ => bail!("sol: amf must be 0 or 3"),
    }
    let mut out = vec![0x00, 0xbf];
    out.extend((body.len() as u32).to_be_bytes());
    out.extend(body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, amf: u8, body: &[u8]) -> Vec<u8> {
        let mut b = b"TCSO\0\x04\0\0\0\0".to_vec();
        b.extend((name.len() as u16).to_be_bytes());
        b.extend(name.as_bytes());
        b.extend([0, 0, 0, amf]);
        b.extend(body);
        let mut out = vec![0x00, 0xbf];
        out.extend((b.len() as u32).to_be_bytes());
        out.extend(b);
        out
    }

    #[test]
    fn amf0_roundtrip() {
        // map2beaten = true, score = 12.0, who = "x", list = [1.5], obj = {a: null}
        let mut body = vec![];
        body.extend(b"\x00\x0amap2beaten\x01\x01\x00");
        body.extend(b"\x00\x05score\x00");
        body.extend(12f64.to_be_bytes());
        body.push(0);
        body.extend(b"\x00\x03who\x02\x00\x01x\x00");
        body.extend(b"\x00\x04list\x0a\x00\x00\x00\x01\x00");
        body.extend(1.5f64.to_be_bytes());
        body.push(0);
        body.extend(b"\x00\x03obj\x03\x00\x01a\x05\x00\x00\x09\x00");
        let f = file("vertigo", 0, &body);
        let v = decode(&f).unwrap();
        assert_eq!(v["data"]["map2beaten"], true);
        assert_eq!(v["data"]["score"].to_string(), "12.0");
        assert_eq!(v["data"]["obj"]["a"], Value::Null);
        assert_eq!(encode(&v).unwrap(), f);
    }

    #[test]
    fn amf3_roundtrip() {
        // level = "Lyzar" (AMF3 string 0x06, U29 header 0x0b)
        let f = file("resume", 3, b"\x0blevel\x06\x0bLyzar\x00");
        let v = decode(&f).unwrap();
        assert_eq!(v["data"]["level"], "Lyzar");
        assert_eq!(encode(&v).unwrap(), f);
        assert!(decode(&f[..f.len() - 1]).is_err());
    }
}
