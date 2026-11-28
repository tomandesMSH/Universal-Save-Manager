//! Godot's binary Variant format, as written by `FileAccess.store_var` and
//! `var_to_bytes` (Godot 4) or `File.store_var` (Godot 3).
//!
//! Plain values become plain JSON: dictionaries with string keys are objects,
//! arrays are arrays, ints are integers and floats always carry a `.` or an
//! exponent. Everything else is a one-key object naming its type, such as
//! `{"$Vector2": [1920.0, 1080.0]}` or `{"$PackedByteArray": [1, 2]}`.
//!
//! Godot picks the encoding of a number from its value (64-bit only when it
//! doesn't fit in 32), and a 32-bit float is shown as the exact double it
//! stands for, so encoding reproduces the original bytes.

use anyhow::{bail, Context, Result};
use serde_json::{Map, Number, Value};

const FLAG_64: u32 = 1 << 16;

#[derive(Clone, Copy, PartialEq)]
enum Ver {
    G3,
    G4,
}

fn ver(v: u8) -> Result<Ver> {
    match v {
        3 => Ok(Ver::G3),
        4 => Ok(Ver::G4),
        _ => bail!("godot_variant: version must be 3 or 4"),
    }
}

/// Fixed-size float structs: (name, Godot 3 id, Godot 4 id, component count).
const FLOAT_STRUCTS: &[(&str, Option<u32>, Option<u32>, usize)] = &[
    ("Vector2", Some(5), Some(5), 2),
    ("Rect2", Some(6), Some(7), 4),
    ("Vector3", Some(7), Some(9), 3),
    ("Transform2D", Some(8), Some(11), 6),
    ("Vector4", None, Some(12), 4),
    ("Plane", Some(9), Some(14), 4),
    ("Quaternion", Some(10), Some(15), 4),
    ("AABB", Some(11), Some(16), 6),
    ("Basis", Some(12), Some(17), 9),
    ("Transform3D", Some(13), Some(18), 12),
    ("Projection", None, Some(19), 16),
    ("Color", Some(14), Some(20), 4),
];

/// Fixed-size int structs (Godot 4 only).
const INT_STRUCTS: &[(&str, u32, usize)] =
    &[("Vector2i", 6, 2), ("Rect2i", 8, 4), ("Vector3i", 10, 3), ("Vector4i", 13, 4)];

#[derive(Clone, Copy)]
enum Elem {
    Byte,
    I32,
    I64,
    F32,
    F64,
    Str,
    /// n f32 components per element (vector and color arrays)
    F32s(usize),
}

/// Packed arrays: (name, Godot 3 id, Godot 4 id, element).
const PACKED: &[(&str, Option<u32>, Option<u32>, Elem)] = &[
    ("PackedByteArray", Some(20), Some(29), Elem::Byte),
    ("PackedInt32Array", Some(21), Some(30), Elem::I32),
    ("PackedInt64Array", None, Some(31), Elem::I64),
    ("PackedFloat32Array", Some(22), Some(32), Elem::F32),
    ("PackedFloat64Array", None, Some(33), Elem::F64),
    ("PackedStringArray", Some(23), Some(34), Elem::Str),
    ("PackedVector2Array", Some(24), Some(35), Elem::F32s(2)),
    ("PackedVector3Array", Some(25), Some(36), Elem::F32s(3)),
    ("PackedColorArray", Some(26), Some(37), Elem::F32s(4)),
    ("PackedVector4Array", None, Some(38), Elem::F32s(4)),
];

fn id_for(v: Ver, g3: Option<u32>, g4: Option<u32>) -> Option<u32> {
    match v {
        Ver::G3 => g3,
        Ver::G4 => g4,
    }
}

fn dict_id(v: Ver) -> u32 {
    if v == Ver::G3 { 18 } else { 27 }
}
fn array_id(v: Ver) -> u32 {
    if v == Ver::G3 { 19 } else { 28 }
}

// ---------- decoding ----------

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.pos.checked_add(n).filter(|e| *e <= self.b.len());
        let end = end.with_context(|| format!("godot_variant: data ends early at byte {}", self.pos))?;
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }
    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_bits(u64::from_le_bytes(self.take(8)?.try_into()?)))
    }
    fn string(&mut self) -> Result<String> {
        let len = self.u32()? as usize;
        let s = String::from_utf8(self.take(len)?.to_vec()).context("godot_variant: string is not UTF-8")?;
        let pad = (4 - len % 4) % 4;
        if self.take(pad)?.iter().any(|b| *b != 0) {
            bail!("godot_variant: unexpected string padding");
        }
        Ok(s)
    }
}

fn float_value(f: f64) -> Result<Value> {
    if !f.is_finite() {
        bail!("godot_variant: NaN or infinity can't be shown as JSON");
    }
    // `{:?}` is the shortest text that parses back to the same double and
    // always has a `.` or an exponent, so it stays a float.
    let text = format!("{f:?}");
    Ok(serde_json::from_str(&text)?)
}

fn tagged(name: &str, v: Value) -> Value {
    let mut m = Map::new();
    m.insert(format!("${name}"), v);
    Value::Object(m)
}

fn read(r: &mut Reader, v: Ver, depth: usize) -> Result<Value> {
    if depth > 256 {
        bail!("godot_variant: nested too deeply");
    }
    let header = r.u32()?;
    let ty = header & 0xFFFF;
    let flags = header >> 16;
    let is64 = header & FLAG_64 != 0;
    let plain = |r: &mut Reader| -> Result<()> {
        if flags != 0 {
            bail!("godot_variant: unsupported flags {flags:#x} on type {ty}")
        }
        let _ = r;
        Ok(())
    };
    Ok(match ty {
        0 => {
            plain(r)?;
            Value::Null
        }
        1 => {
            plain(r)?;
            match r.u32()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                x => bail!("godot_variant: bool with value {x}"),
            }
        }
        2 => {
            if flags & !1 != 0 {
                bail!("godot_variant: unsupported int flags {flags:#x}");
            }
            let n = if is64 { r.i64()? } else { r.i32()? as i64 };
            if is64 == (i32::try_from(n).is_ok()) {
                bail!("godot_variant: int {n} not in Godot's usual width");
            }
            Value::from(n)
        }
        3 => {
            if flags & !1 != 0 {
                bail!("godot_variant: unsupported float flags {flags:#x}");
            }
            let f = if is64 { r.f64()? } else { r.f32()? as f64 };
            if is64 == ((f as f32) as f64 == f) {
                bail!("godot_variant: float {f} not in Godot's usual width");
            }
            float_value(f)?
        }
        4 => {
            plain(r)?;
            Value::String(r.string()?)
        }
        21 if v == Ver::G4 => {
            plain(r)?;
            tagged("StringName", Value::String(r.string()?))
        }
        t if t == dict_id(v) => {
            plain(r)?;
            let count = r.u32()?;
            if count & 0x8000_0000 != 0 {
                bail!("godot_variant: shared dictionary flag is not supported");
            }
            let mut pairs = Vec::with_capacity(count.min(1 << 16) as usize);
            for _ in 0..count {
                let key = read(r, v, depth + 1)?;
                pairs.push((key, read(r, v, depth + 1)?));
            }
            // keys that aren't all strings (ints, vectors): keep them as a
            // list of [key, value] pairs
            if !pairs.iter().all(|(k, _)| k.is_string()) {
                let list = pairs.into_iter().map(|(k, x)| Value::Array(vec![k, x])).collect();
                return Ok(tagged("Dictionary", Value::Array(list)));
            }
            let mut m = Map::new();
            for (k, x) in pairs {
                let Value::String(key) = k else { unreachable!() };
                if m.insert(key.clone(), x).is_some() {
                    bail!("godot_variant: duplicate key `{key}`");
                }
            }
            if m.len() == 1 && m.keys().next().is_some_and(|k| k.starts_with('$')) {
                bail!("godot_variant: a one-key dictionary named `$...` would read as a typed value");
            }
            Value::Object(m)
        }
        t if t == array_id(v) => {
            plain(r)?;
            let count = r.u32()?;
            if count & 0x8000_0000 != 0 {
                bail!("godot_variant: shared array flag is not supported");
            }
            let items = (0..count).map(|_| read(r, v, depth + 1)).collect::<Result<Vec<_>>>()?;
            Value::Array(items)
        }
        t => {
            plain(r)?;
            if let Some((name, _, _, n)) = FLOAT_STRUCTS.iter().find(|(_, g3, g4, _)| id_for(v, *g3, *g4) == Some(t)) {
                let vals = (0..*n).map(|_| float_value(r.f32()? as f64)).collect::<Result<Vec<_>>>()?;
                return Ok(tagged(name, Value::Array(vals)));
            }
            if v == Ver::G4 {
                if let Some((name, _, n)) = INT_STRUCTS.iter().find(|(_, id, _)| *id == t) {
                    let vals = (0..*n).map(|_| Ok(Value::from(r.i32()?))).collect::<Result<Vec<_>>>()?;
                    return Ok(tagged(name, Value::Array(vals)));
                }
            }
            if let Some((name, _, _, el)) = PACKED.iter().find(|(_, g3, g4, _)| id_for(v, *g3, *g4) == Some(t)) {
                let count = r.u32()? as usize;
                let mut vals = Vec::new();
                if let Elem::Byte = el {
                    vals.extend(r.take(count)?.iter().map(|b| Value::from(*b)));
                    r.take((4 - count % 4) % 4)?;
                } else {
                    let n = if let Elem::F32s(k) = el { count * k } else { count };
                    for _ in 0..n {
                        vals.push(match el {
                            Elem::I32 => Value::from(r.i32()?),
                            Elem::I64 => Value::from(r.i64()?),
                            Elem::F64 => float_value(r.f64()?)?,
                            Elem::Str => Value::String(r.string()?),
                            Elem::F32 | Elem::F32s(_) => float_value(r.f32()? as f64)?,
                            Elem::Byte => unreachable!(),
                        });
                    }
                }
                return Ok(tagged(name, Value::Array(vals)));
            }
            bail!("godot_variant: type {t} (node paths, objects, callables...) is not supported")
        }
    })
}

pub fn decode(b: &[u8], version: u8, length_prefix: bool) -> Result<Value> {
    let v = ver(version)?;
    let mut r = Reader { b, pos: 0 };
    if length_prefix {
        let len = r.u32()? as usize;
        if len != b.len() - 4 {
            bail!("godot_variant: length prefix says {len} bytes, the file has {}", b.len() - 4);
        }
    }
    let val = read(&mut r, v, 0)?;
    if r.pos != b.len() {
        bail!("godot_variant: {} bytes left after the value", b.len() - r.pos);
    }
    Ok(val)
}

// ---------- encoding ----------

fn put(out: &mut Vec<u8>, x: u32) {
    out.extend_from_slice(&x.to_le_bytes());
}

fn put_string(out: &mut Vec<u8>, s: &str) {
    put(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
    out.resize(out.len() + (4 - s.len() % 4) % 4, 0);
}

/// Whether the number was written as a float (`1.0`, `1e3`) or an int (`1`).
fn number_parts(n: &Number) -> Result<NumKind> {
    let text = n.to_string();
    if text.contains(['.', 'e', 'E']) {
        Ok(NumKind::Float(text.parse::<f64>().with_context(|| format!("`{text}` is not a number"))?))
    } else {
        Ok(NumKind::Int(text.parse::<i64>().with_context(|| format!("`{text}` does not fit a 64-bit int"))?))
    }
}

enum NumKind {
    Int(i64),
    Float(f64),
}

fn as_f64(v: &Value) -> Result<f64> {
    match v {
        Value::Number(n) => Ok(match number_parts(n)? {
            NumKind::Int(i) => i as f64,
            NumKind::Float(f) => f,
        }),
        other => bail!("expected a number, got {other}"),
    }
}

fn as_i64(v: &Value) -> Result<i64> {
    match v {
        Value::Number(n) => match number_parts(n)? {
            NumKind::Int(i) => Ok(i),
            NumKind::Float(f) if f.fract() == 0.0 => Ok(f as i64),
            NumKind::Float(f) => bail!("expected a whole number, got {f}"),
        },
        other => bail!("expected a number, got {other}"),
    }
}

fn list<'a>(name: &str, v: &'a Value) -> Result<&'a Vec<Value>> {
    v.as_array().with_context(|| format!("${name} must hold a list"))
}

fn write(out: &mut Vec<u8>, val: &Value, v: Ver) -> Result<()> {
    match val {
        Value::Null => put(out, 0),
        Value::Bool(b) => {
            put(out, 1);
            put(out, *b as u32);
        }
        Value::Number(n) => match number_parts(n)? {
            NumKind::Int(i) => match i32::try_from(i) {
                Ok(small) => {
                    put(out, 2);
                    put(out, small as u32);
                }
                Err(_) => {
                    put(out, 2 | FLAG_64);
                    out.extend_from_slice(&i.to_le_bytes());
                }
            },
            NumKind::Float(f) => {
                if (f as f32) as f64 == f {
                    put(out, 3);
                    put(out, (f as f32).to_bits());
                } else {
                    put(out, 3 | FLAG_64);
                    out.extend_from_slice(&f.to_bits().to_le_bytes());
                }
            }
        },
        Value::String(s) => {
            put(out, 4);
            put_string(out, s);
        }
        Value::Array(items) => {
            put(out, array_id(v));
            put(out, items.len() as u32);
            for it in items {
                write(out, it, v)?;
            }
        }
        Value::Object(m) => {
            if m.len() == 1 {
                let (k, inner) = m.iter().next().unwrap();
                if let Some(name) = k.strip_prefix('$') {
                    return write_tagged(out, name, inner, v);
                }
            }
            put(out, dict_id(v));
            put(out, m.len() as u32);
            for (k, x) in m {
                put(out, 4);
                put_string(out, k);
                write(out, x, v)?;
            }
        }
    }
    Ok(())
}

fn write_tagged(out: &mut Vec<u8>, name: &str, inner: &Value, v: Ver) -> Result<()> {
    if name == "Dictionary" {
        let pairs = list(name, inner)?;
        put(out, dict_id(v));
        put(out, pairs.len() as u32);
        for p in pairs {
            match p.as_array().map(Vec::as_slice) {
                Some([k, x]) => {
                    write(out, k, v)?;
                    write(out, x, v)?;
                }
                _ => bail!("$Dictionary holds [key, value] pairs"),
            }
        }
        return Ok(());
    }
    if name == "StringName" && v == Ver::G4 {
        put(out, 21);
        put_string(out, inner.as_str().context("$StringName must hold text")?);
        return Ok(());
    }
    if let Some((_, g3, g4, n)) = FLOAT_STRUCTS.iter().find(|(nm, ..)| *nm == name) {
        let id = id_for(v, *g3, *g4).with_context(|| format!("${name} doesn't exist in this Godot version"))?;
        let vals = list(name, inner)?;
        if vals.len() != *n {
            bail!("${name} needs {n} numbers, got {}", vals.len());
        }
        put(out, id);
        for x in vals {
            put(out, (as_f64(x)? as f32).to_bits());
        }
        return Ok(());
    }
    if let Some((_, id, n)) = INT_STRUCTS.iter().find(|(nm, ..)| *nm == name).filter(|_| v == Ver::G4) {
        let vals = list(name, inner)?;
        if vals.len() != *n {
            bail!("${name} needs {n} numbers, got {}", vals.len());
        }
        put(out, *id);
        for x in vals {
            let i = i32::try_from(as_i64(x)?).with_context(|| format!("${name} values must fit 32 bits"))?;
            put(out, i as u32);
        }
        return Ok(());
    }
    if let Some((_, g3, g4, el)) = PACKED.iter().find(|(nm, ..)| *nm == name) {
        let id = id_for(v, *g3, *g4).with_context(|| format!("${name} doesn't exist in this Godot version"))?;
        let vals = list(name, inner)?;
        put(out, id);
        let count = match el {
            Elem::F32s(k) => {
                if vals.len() % k != 0 {
                    bail!("${name} needs a multiple of {k} numbers");
                }
                vals.len() / k
            }
            _ => vals.len(),
        };
        put(out, count as u32);
        match el {
            Elem::Byte => {
                for x in vals {
                    out.push(u8::try_from(as_i64(x)?).context("byte values are 0 to 255")?);
                }
                out.resize(out.len() + (4 - count % 4) % 4, 0);
            }
            Elem::I32 => {
                for x in vals {
                    put(out, i32::try_from(as_i64(x)?).context("value must fit 32 bits")? as u32);
                }
            }
            Elem::I64 => {
                for x in vals {
                    out.extend_from_slice(&as_i64(x)?.to_le_bytes());
                }
            }
            Elem::F32 | Elem::F32s(_) => {
                for x in vals {
                    put(out, (as_f64(x)? as f32).to_bits());
                }
            }
            Elem::F64 => {
                for x in vals {
                    out.extend_from_slice(&as_f64(x)?.to_bits().to_le_bytes());
                }
            }
            Elem::Str => {
                for x in vals {
                    put_string(out, x.as_str().with_context(|| format!("${name} holds text"))?);
                }
            }
        }
        return Ok(());
    }
    bail!("unknown typed value `${name}`")
}

pub fn encode(val: &Value, version: u8, length_prefix: bool) -> Result<Vec<u8>> {
    let v = ver(version)?;
    let mut body = Vec::new();
    write(&mut body, val, v)?;
    if !length_prefix {
        return Ok(body);
    }
    let mut out = Vec::with_capacity(body.len() + 4);
    put(&mut out, body.len() as u32);
    out.extend(body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(b: &[u8], version: u8, prefix: bool) -> Value {
        let v = decode(b, version, prefix).unwrap();
        assert_eq!(encode(&v, version, prefix).unwrap(), b, "{v}");
        v
    }

    #[test]
    fn godot4_values() {
        let mut b = vec![];
        put(&mut b, 27);
        put(&mut b, 5);
        for (k, val) in [("a", 1i64), ("big", 1 << 40)] {
            put(&mut b, 4);
            put_string(&mut b, k);
            write(&mut b, &Value::from(val), Ver::G4).unwrap();
        }
        put(&mut b, 4);
        put_string(&mut b, "vol");
        put(&mut b, 3);
        put(&mut b, 0.5f32.to_bits());
        put(&mut b, 4);
        put_string(&mut b, "third");
        put(&mut b, 3 | FLAG_64);
        b.extend_from_slice(&(1.0f64 / 3.0).to_bits().to_le_bytes());
        put(&mut b, 4);
        put_string(&mut b, "res");
        put(&mut b, 6);
        put(&mut b, 1920);
        put(&mut b, 1080);
        let mut file = vec![];
        put(&mut file, b.len() as u32);
        file.extend(&b);
        let v = roundtrip(&file, 4, true);
        assert_eq!(v["big"], Value::from(1i64 << 40));
        assert_eq!(v["vol"].to_string(), "0.5");
        assert_eq!(v["res"]["$Vector2i"][0], Value::from(1920));

        // an edit keeps Godot's own encoding rules
        let mut edited = v.clone();
        edited["vol"] = serde_json::from_str("0.25").unwrap();
        let out = encode(&edited, 4, true).unwrap();
        assert_eq!(decode(&out, 4, true).unwrap()["vol"].to_string(), "0.25");
    }

    #[test]
    fn godot3_vectors_and_floats() {
        let mut b = vec![];
        put(&mut b, 18);
        put(&mut b, 2);
        put(&mut b, 4);
        put_string(&mut b, "res");
        put(&mut b, 5);
        put(&mut b, 1600f32.to_bits());
        put(&mut b, 900f32.to_bits());
        put(&mut b, 4);
        put_string(&mut b, "list");
        put(&mut b, 19);
        put(&mut b, 2);
        put(&mut b, 3);
        put(&mut b, 0.1f32.to_bits());
        put(&mut b, 0);
        let v = roundtrip(&b, 3, false);
        assert_eq!(v["res"]["$Vector2"][1].to_string(), "900.0");
        assert_eq!(v["list"][0].to_string(), "0.10000000149011612");
        assert_eq!(v["list"][1], Value::Null);
    }

    #[test]
    fn int_keys_become_pairs() {
        let mut b = vec![];
        put(&mut b, 18);
        put(&mut b, 2);
        for (k, x) in [(0, 1), (1, 0)] {
            put(&mut b, 2);
            put(&mut b, k);
            put(&mut b, 2);
            put(&mut b, x);
        }
        let v = roundtrip(&b, 3, false);
        assert_eq!(v.to_string(), r#"{"$Dictionary":[[0,1],[1,0]]}"#);
    }

    #[test]
    fn rejects_what_it_cannot_keep() {
        let mut b = vec![];
        put(&mut b, 22); // NodePath in Godot 4
        put(&mut b, 0);
        assert!(decode(&b, 4, false).is_err());
        let mut short = vec![];
        put(&mut short, 9);
        put(&mut short, 4);
        assert!(decode(&short, 4, true).is_err(), "wrong length prefix");
    }
}
