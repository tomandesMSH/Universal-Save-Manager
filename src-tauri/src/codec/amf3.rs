//! AMF3, the binary format of Flash and AIR (`ByteArray.writeObject`,
//! SharedObjects). Rusty Lake games save one AMF3 value per file.
//!
//! JSON form:
//! * integer -> int, double -> float (always written with `.` or an exponent),
//!   so the two stay apart and the file comes back byte for byte;
//! * anonymous dynamic objects -> JSON objects; arrays without named keys ->
//!   JSON arrays;
//! * everything else is a one-key object: `{"$Array": {"dense", "assoc"}}`,
//!   `{"$Object": {"class", "sealed", "dynamic"}}`, `{"$Date": ms}`,
//!   `{"$ByteArray": base64}`, `{"$Xml": text}`, `{"$XmlDoc": text}`,
//!   `{"$undefined": null}`, and `{"$ref": n}` for the n-th object seen
//!   before (AMF3 writes a repeated object once).
//!
//! Encoding references strings and traits it has already written, as Flash
//! does.

use anyhow::{bail, Context, Result};
use base64::Engine;
use serde_json::{Map, Value};

const TAGS: &[&str] = &["$Array", "$Object", "$ref", "$Date", "$ByteArray", "$Xml", "$XmlDoc", "$undefined"];
const INT_MIN: i64 = -(1 << 28);
const INT_MAX: i64 = (1 << 28) - 1;

#[derive(Clone, PartialEq)]
struct Traits {
    class: String,
    dynamic: bool,
    sealed: Vec<String>,
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
    strings: Vec<String>,
    /// Marker of each referenceable value, in order.
    objects: usize,
    traits: Vec<Traits>,
}

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Result<u8> {
        let v = *self.b.get(self.i).context("amf3: unexpected end of data")?;
        self.i += 1;
        Ok(v)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.b.len()).context("amf3: unexpected end of data")?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    fn u29(&mut self) -> Result<u32> {
        let mut v = 0u32;
        for n in 0..4 {
            let x = self.u8()? as u32;
            if n < 3 {
                v = (v << 7) | (x & 0x7f);
                if x & 0x80 == 0 {
                    return Ok(v);
                }
            } else {
                v = (v << 8) | x;
            }
        }
        Ok(v)
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<String> {
        let h = self.u29()?;
        if h & 1 == 0 {
            return self.strings.get((h >> 1) as usize).cloned().context("amf3: bad string reference");
        }
        let s = std::str::from_utf8(self.take((h >> 1) as usize)?).context("amf3: string is not UTF-8")?.to_string();
        if !s.is_empty() {
            self.strings.push(s.clone());
        }
        Ok(s)
    }
    /// Returns Some(reference) when the header points at an earlier object.
    fn obj_header(&mut self) -> Result<std::result::Result<u32, Value>> {
        let h = self.u29()?;
        if h & 1 == 0 {
            let n = h >> 1;
            if n as usize >= self.objects {
                bail!("amf3: bad object reference");
            }
            return Ok(Err(tagged("$ref", Value::from(n))));
        }
        self.objects += 1;
        Ok(Ok(h >> 1))
    }
}

fn tagged(name: &str, v: Value) -> Value {
    let mut m = Map::new();
    m.insert(name.to_string(), v);
    Value::Object(m)
}

fn float_value(f: f64) -> Result<Value> {
    if !f.is_finite() {
        bail!("amf3: NaN or infinity can't be shown as JSON");
    }
    Ok(serde_json::from_str(&format!("{f:?}"))?)
}

fn looks_tagged(m: &Map<String, Value>) -> bool {
    m.len() == 1 && TAGS.contains(&m.keys().next().unwrap().as_str())
}

fn read(r: &mut Reader, depth: usize) -> Result<Value> {
    if depth > 512 {
        bail!("amf3: nested too deeply");
    }
    let m = r.u8()?;
    Ok(match m {
        0x00 => tagged("$undefined", Value::Null),
        0x01 => Value::Null,
        0x02 => Value::Bool(false),
        0x03 => Value::Bool(true),
        0x04 => {
            let v = r.u29()? as i64;
            Value::from(if v & (1 << 28) != 0 { v - (1 << 29) } else { v })
        }
        0x05 => float_value(r.f64()?)?,
        0x06 => Value::String(r.string()?),
        0x07 | 0x0b => match r.obj_header()? {
            Err(rf) => rf,
            Ok(n) => {
                let s = std::str::from_utf8(r.take(n as usize)?).context("amf3: XML is not UTF-8")?;
                tagged(if m == 0x07 { "$XmlDoc" } else { "$Xml" }, Value::String(s.into()))
            }
        },
        0x08 => match r.obj_header()? {
            Err(rf) => rf,
            Ok(_) => tagged("$Date", float_value(r.f64()?)?),
        },
        0x0c => match r.obj_header()? {
            Err(rf) => rf,
            Ok(n) => {
                let b = r.take(n as usize)?;
                tagged("$ByteArray", Value::String(base64::engine::general_purpose::STANDARD.encode(b)))
            }
        },
        0x09 => match r.obj_header()? {
            Err(rf) => rf,
            Ok(n) => {
                let mut assoc = Map::new();
                loop {
                    let k = r.string()?;
                    if k.is_empty() {
                        break;
                    }
                    let v = read(r, depth + 1)?;
                    if assoc.insert(k.clone(), v).is_some() {
                        bail!("amf3: array key `{k}` appears twice");
                    }
                }
                let dense = (0..n).map(|_| read(r, depth + 1)).collect::<Result<Vec<_>>>()?;
                if assoc.is_empty() {
                    Value::Array(dense)
                } else {
                    let mut a = Map::new();
                    a.insert("assoc".into(), Value::Object(assoc));
                    a.insert("dense".into(), Value::Array(dense));
                    tagged("$Array", Value::Object(a))
                }
            }
        },
        0x0a => match r.obj_header()? {
            Err(rf) => rf,
            Ok(h) => {
                let traits = if h & 1 == 0 {
                    r.traits.get((h >> 1) as usize).cloned().context("amf3: bad traits reference")?
                } else {
                    if h & 2 != 0 {
                        bail!("amf3: externalizable objects are not supported");
                    }
                    let dynamic = h & 4 != 0;
                    let class = r.string()?;
                    let sealed = (0..h >> 3).map(|_| r.string()).collect::<Result<Vec<_>>>()?;
                    let t = Traits { class, dynamic, sealed };
                    r.traits.push(t.clone());
                    t
                };
                let mut sealed = Map::new();
                for k in &traits.sealed {
                    let v = read(r, depth + 1)?;
                    sealed.insert(k.clone(), v);
                }
                let mut dynamic = Map::new();
                if traits.dynamic {
                    loop {
                        let k = r.string()?;
                        if k.is_empty() {
                            break;
                        }
                        let v = read(r, depth + 1)?;
                        if dynamic.insert(k.clone(), v).is_some() {
                            bail!("amf3: object key `{k}` appears twice");
                        }
                    }
                }
                if traits.class.is_empty() && traits.dynamic && traits.sealed.is_empty() {
                    if looks_tagged(&dynamic) {
                        bail!("amf3: object with the single key `{}` can't be told apart from a tagged value", dynamic.keys().next().unwrap());
                    }
                    Value::Object(dynamic)
                } else {
                    let mut o = Map::new();
                    o.insert("class".into(), Value::String(traits.class));
                    o.insert("sealed".into(), Value::Object(sealed));
                    o.insert("dynamic".into(), if traits.dynamic { Value::Object(dynamic) } else { Value::Null });
                    tagged("$Object", Value::Object(o))
                }
            }
        },
        other => bail!("amf3: type 0x{other:02x} (vector or dictionary) is not supported"),
    })
}

pub fn decode(b: &[u8]) -> Result<Value> {
    let mut r = Reader { b, i: 0, strings: vec![], objects: 0, traits: vec![] };
    let v = read(&mut r, 0)?;
    if r.i != b.len() {
        bail!("amf3: {} bytes left after the value", b.len() - r.i);
    }
    Ok(v)
}

/// The body of an AMF3 SharedObject (.sol): name and value pairs, each
/// followed by a zero byte, sharing one string and object table.
pub fn decode_pairs(b: &[u8]) -> Result<Map<String, Value>> {
    let mut r = Reader { b, i: 0, strings: vec![], objects: 0, traits: vec![] };
    let mut m = Map::new();
    while r.i < b.len() {
        let k = r.string()?;
        let v = read(&mut r, 0)?;
        if r.u8()? != 0 {
            bail!("amf3: missing zero byte after `{k}`");
        }
        if m.insert(k.clone(), v).is_some() {
            bail!("amf3: `{k}` appears twice");
        }
    }
    Ok(m)
}

pub fn encode_pairs(m: &Map<String, Value>) -> Result<Vec<u8>> {
    let mut w = Writer { out: vec![], strings: Default::default(), objects: vec![], traits: vec![] };
    for (k, v) in m {
        w.string(k)?;
        write(&mut w, v)?;
        w.out.push(0);
    }
    Ok(w.out)
}

pub(super) fn float_json(f: f64) -> Result<Value> {
    float_value(f)
}

struct Writer {
    out: Vec<u8>,
    strings: std::collections::HashMap<String, u32>,
    /// Marker of each object written, so `$ref` can use the right one.
    objects: Vec<u8>,
    traits: Vec<Traits>,
}

impl Writer {
    fn u29(&mut self, v: u32) -> Result<()> {
        if v >= 1 << 29 {
            bail!("amf3: {v} is too large");
        }
        if v < 0x80 {
            self.out.push(v as u8);
        } else if v < 0x4000 {
            self.out.extend([(v >> 7) as u8 | 0x80, (v & 0x7f) as u8]);
        } else if v < 0x20_0000 {
            self.out.extend([(v >> 14) as u8 | 0x80, (v >> 7) as u8 | 0x80, (v & 0x7f) as u8]);
        } else {
            self.out.extend([(v >> 22) as u8 | 0x80, (v >> 15) as u8 | 0x80, (v >> 8) as u8 | 0x80, v as u8]);
        }
        Ok(())
    }
    fn string(&mut self, s: &str) -> Result<()> {
        if s.is_empty() {
            return self.u29(1);
        }
        if let Some(&i) = self.strings.get(s) {
            return self.u29(i << 1);
        }
        let n = self.strings.len() as u32;
        self.strings.insert(s.to_string(), n);
        self.u29(((s.len() as u32) << 1) | 1)?;
        self.out.extend_from_slice(s.as_bytes());
        Ok(())
    }
    fn f64(&mut self, f: f64) {
        self.out.extend_from_slice(&f.to_be_bytes());
    }
    fn begin(&mut self, marker: u8) {
        self.out.push(marker);
        self.objects.push(marker);
    }
}

fn number(v: &Value) -> Result<f64> {
    v.as_f64().with_context(|| format!("amf3: expected a number, got {v}"))
}

fn write(w: &mut Writer, v: &Value) -> Result<()> {
    match v {
        Value::Null => w.out.push(0x01),
        Value::Bool(b) => w.out.push(if *b { 0x03 } else { 0x02 }),
        Value::Number(n) => {
            let text = n.to_string();
            let int = if text.contains(['.', 'e', 'E']) { None } else { text.parse::<i64>().ok() };
            match int {
                Some(i) if (INT_MIN..=INT_MAX).contains(&i) => {
                    w.out.push(0x04);
                    w.u29((i as u32) & 0x1fff_ffff)?;
                }
                _ => {
                    w.out.push(0x05);
                    w.f64(text.parse::<f64>().with_context(|| format!("amf3: `{text}` is not a number"))?);
                }
            }
        }
        Value::String(s) => {
            w.out.push(0x06);
            w.string(s)?;
        }
        Value::Array(items) => {
            w.begin(0x09);
            w.u29(((items.len() as u32) << 1) | 1)?;
            w.u29(1)?;
            for x in items {
                write(w, x)?;
            }
        }
        Value::Object(m) if looks_tagged(m) => {
            let (tag, inner) = m.iter().next().unwrap();
            write_tagged(w, tag, inner)?;
        }
        Value::Object(m) => {
            write_object(w, &Traits { class: String::new(), dynamic: true, sealed: vec![] }, &Map::new(), Some(m))?;
        }
    }
    Ok(())
}

fn write_object(w: &mut Writer, t: &Traits, sealed: &Map<String, Value>, dynamic: Option<&Map<String, Value>>) -> Result<()> {
    w.begin(0x0a);
    if let Some(i) = w.traits.iter().position(|x| x == t) {
        w.u29(((i as u32) << 2) | 1)?;
    } else {
        w.u29(((t.sealed.len() as u32) << 4) | if t.dynamic { 8 } else { 0 } | 3)?;
        w.string(&t.class)?;
        for k in &t.sealed {
            w.string(k)?;
        }
        w.traits.push(t.clone());
    }
    for k in &t.sealed {
        write(w, sealed.get(k).with_context(|| format!("amf3: sealed member `{k}` is missing"))?)?;
    }
    if let Some(d) = dynamic {
        for (k, x) in d {
            if k.is_empty() {
                bail!("amf3: object keys can't be empty");
            }
            w.string(k)?;
            write(w, x)?;
        }
        w.u29(1)?;
    }
    Ok(())
}

fn write_tagged(w: &mut Writer, tag: &str, inner: &Value) -> Result<()> {
    match tag {
        "$undefined" => w.out.push(0x00),
        "$ref" => {
            let n = inner.as_u64().context("amf3: $ref must hold an index")? as usize;
            let marker = *w.objects.get(n).with_context(|| format!("amf3: $ref {n} points past the objects written so far"))?;
            w.out.push(marker);
            w.u29((n as u32) << 1)?;
        }
        "$Date" => {
            w.begin(0x08);
            w.u29(1)?;
            w.f64(number(inner)?);
        }
        "$ByteArray" => {
            let b = base64::engine::general_purpose::STANDARD
                .decode(inner.as_str().context("amf3: $ByteArray must hold base64 text")?)
                .context("amf3: $ByteArray is not valid base64")?;
            w.begin(0x0c);
            w.u29(((b.len() as u32) << 1) | 1)?;
            w.out.extend_from_slice(&b);
        }
        "$Xml" | "$XmlDoc" => {
            let s = inner.as_str().with_context(|| format!("amf3: {tag} must hold text"))?;
            w.begin(if tag == "$Xml" { 0x0b } else { 0x07 });
            w.u29(((s.len() as u32) << 1) | 1)?;
            w.out.extend_from_slice(s.as_bytes());
        }
        "$Array" => {
            let o = inner.as_object().context("amf3: $Array must hold {dense, assoc}")?;
            let dense = o.get("dense").and_then(Value::as_array).context("amf3: $Array needs a dense list")?;
            let assoc = o.get("assoc").and_then(Value::as_object).context("amf3: $Array needs an assoc object")?;
            w.begin(0x09);
            w.u29(((dense.len() as u32) << 1) | 1)?;
            for (k, x) in assoc {
                if k.is_empty() {
                    bail!("amf3: array keys can't be empty");
                }
                w.string(k)?;
                write(w, x)?;
            }
            w.u29(1)?;
            for x in dense {
                write(w, x)?;
            }
        }
        "$Object" => {
            let o = inner.as_object().context("amf3: $Object must hold {class, sealed, dynamic}")?;
            let class = o.get("class").and_then(Value::as_str).context("amf3: $Object needs a class")?;
            let sealed = o.get("sealed").and_then(Value::as_object).context("amf3: $Object needs sealed members")?;
            let dynamic = match o.get("dynamic") {
                None | Some(Value::Null) => None,
                Some(Value::Object(d)) => Some(d),
                Some(_) => bail!("amf3: $Object dynamic must be an object or null"),
            };
            let t = Traits { class: class.into(), dynamic: dynamic.is_some(), sealed: sealed.keys().cloned().collect() };
            write_object(w, &t, sealed, dynamic)?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

pub fn encode(v: &Value) -> Result<Vec<u8>> {
    let mut w = Writer { out: vec![], strings: Default::default(), objects: vec![], traits: vec![] };
    write(&mut w, v)?;
    Ok(w.out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rt(b: &[u8]) -> Value {
        let v = decode(b).unwrap();
        assert_eq!(encode(&v).unwrap(), b, "{v}");
        v
    }

    #[test]
    fn values_roundtrip() {
        let v = json!({
            "levels": [1, -1, 268435455, -268435456, 0],
            "big": 268435456, "f": 1.5, "whole": 2.0,
            "name": "x", "again": "x", "none": null, "t": true,
            "nested": {"a": [{"k": 1}, {"k": 2}]},
            "mixed": {"$Array": {"assoc": {"id": "a"}, "dense": [1]}},
            "typed": {"$Object": {"class": "Save", "sealed": {"lvl": 3}, "dynamic": null}},
            "typed2": {"$Object": {"class": "Save", "sealed": {"lvl": 4}, "dynamic": null}},
            "when": {"$Date": 1700000000000.0},
            "raw": {"$ByteArray": "AAEC"},
            "u": {"$undefined": null},
        });
        let b = encode(&v).unwrap();
        let back = rt(&b);
        assert_eq!(back["big"].to_string(), "268435456.0");
        assert_eq!(back["whole"].to_string(), "2.0");
        assert_eq!(back["levels"], v["levels"]);
        assert_eq!(back["typed2"], v["typed2"]);
        assert_eq!(back["mixed"], v["mixed"]);
    }

    #[test]
    fn references_are_kept() {
        // [obj, ref to obj]: 09 05 01 | 0a 0b 01 03 'a' 04 01 01 | 0a 02
        let b = [0x09, 0x05, 0x01, 0x0a, 0x0b, 0x01, 0x03, b'a', 0x04, 0x01, 0x01, 0x0a, 0x02];
        let v = rt(&b);
        assert_eq!(v, json!([{"a": 1}, {"$ref": 1}]));
    }

    #[test]
    fn rejects_what_it_cannot_keep() {
        assert!(decode(&[0x0d, 0x01]).is_err());
        assert!(encode(&json!({"$ref": 5})).is_err());
        // a real object whose only key looks like a tag
        let b = encode(&json!({"$Date": 1.0, "x": 1})).unwrap();
        let mut one = b.clone();
        one.clear();
        one.extend([0x0a, 0x0b, 0x01, 0x0b]);
        one.extend(b"$Date");
        one.extend([0x04, 0x01, 0x01]);
        assert!(decode(&one).is_err());
    }
}
