//! .NET BinaryFormatter streams (MS-NRBF), as Unity games write them with
//! `BinaryFormatter.Serialize`.
//!
//! The JSON form keeps the stream as written, so it comes back byte for byte:
//! `{"records": [...]}`, one entry per top-level record in order. A class is
//! `{"$type": "class", "id", "name", "library", "types", "members": {..}}`;
//! its member values sit inline: primitives as plain JSON (floats always
//! with `.` or an exponent), strings as `{"$str": "...", "id": n}`, a
//! reference to an object written elsewhere as `{"$ref": n}`, null as null.
//! A class that reuses earlier metadata (`ClassWithId`) has `metadata`
//! instead of `name` and `types`. Arrays are `array_prim`, `array_obj`,
//! `array_str` and `array`; runs of nulls in arrays are `{"$nulls": n}`.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const PRIMS: &[(u8, &str)] = &[
    (1, "Boolean"),
    (2, "Byte"),
    (3, "Char"),
    (5, "Decimal"),
    (6, "Double"),
    (7, "Int16"),
    (8, "Int32"),
    (9, "Int64"),
    (10, "SByte"),
    (11, "Single"),
    (12, "TimeSpan"),
    (13, "DateTime"),
    (14, "UInt16"),
    (15, "UInt32"),
    (16, "UInt64"),
    (17, "Null"),
    (18, "String"),
];

fn prim_name(t: u8) -> Result<&'static str> {
    PRIMS.iter().find(|p| p.0 == t).map(|p| p.1).with_context(|| format!("nrbf: unknown primitive type {t}"))
}
fn prim_code(n: &str) -> Result<u8> {
    PRIMS.iter().find(|p| p.1 == n).map(|p| p.0).with_context(|| format!("nrbf: unknown primitive type `{n}`"))
}

/// How a class member is typed (BinaryTypeEnumeration + additional info).
#[derive(Clone)]
enum MemberType {
    Primitive(u8),
    String,
    Object,
    SystemClass(String),
    Class(String, i32),
    ObjectArray,
    StringArray,
    PrimitiveArray(u8),
}

impl MemberType {
    fn to_json(&self) -> Result<Value> {
        Ok(match self {
            MemberType::Primitive(p) => json!(["primitive", prim_name(*p)?]),
            MemberType::String => json!(["string"]),
            MemberType::Object => json!(["object"]),
            MemberType::SystemClass(n) => json!(["system_class", n]),
            MemberType::Class(n, lib) => json!(["class", n, lib]),
            MemberType::ObjectArray => json!(["object_array"]),
            MemberType::StringArray => json!(["string_array"]),
            MemberType::PrimitiveArray(p) => json!(["primitive_array", prim_name(*p)?]),
        })
    }
    fn from_json(v: &Value) -> Result<Self> {
        let a = v.as_array().context("nrbf: a member type is a list like [\"primitive\", \"Int32\"]")?;
        let s = |i: usize| a.get(i).and_then(Value::as_str).context("nrbf: bad member type");
        Ok(match s(0)? {
            "primitive" => MemberType::Primitive(prim_code(s(1)?)?),
            "string" => MemberType::String,
            "object" => MemberType::Object,
            "system_class" => MemberType::SystemClass(s(1)?.into()),
            "class" => MemberType::Class(
                s(1)?.into(),
                a.get(2).and_then(Value::as_i64).context("nrbf: class member type needs a library id")? as i32,
            ),
            "object_array" => MemberType::ObjectArray,
            "string_array" => MemberType::StringArray,
            "primitive_array" => MemberType::PrimitiveArray(prim_code(s(1)?)?),
            other => bail!("nrbf: unknown member type `{other}`"),
        })
    }
}

/// Member names and types of a class, by object id, for `ClassWithId`.
#[derive(Clone)]
struct Meta {
    names: Vec<String>,
    types: Option<Vec<MemberType>>,
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
    meta: HashMap<i32, Meta>,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.b.len()).context("nrbf: unexpected end of data")?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<String> {
        let mut len = 0usize;
        for n in 0..5 {
            let x = self.u8()?;
            len |= ((x & 0x7f) as usize) << (7 * n);
            if x & 0x80 == 0 {
                break;
            }
            if n == 4 {
                bail!("nrbf: bad string length");
            }
        }
        Ok(std::str::from_utf8(self.take(len)?).context("nrbf: string is not UTF-8")?.to_string())
    }
    fn prim(&mut self, t: u8) -> Result<Value> {
        let le = |s: &[u8]| -> [u8; 8] {
            let mut a = [0u8; 8];
            a[..s.len()].copy_from_slice(s);
            a
        };
        Ok(match t {
            1 => Value::Bool(self.u8()? != 0),
            2 => Value::from(self.u8()?),
            3 => {
                let first = self.u8()?;
                let n = match first {
                    0x00..=0x7f => 0,
                    0xc0..=0xdf => 1,
                    0xe0..=0xef => 2,
                    _ => 3,
                };
                let mut v = vec![first];
                v.extend_from_slice(self.take(n)?);
                Value::String(String::from_utf8(v).context("nrbf: Char is not UTF-8")?)
            }
            5 | 18 => Value::String(self.string()?),
            6 => float(f64::from_le_bytes(self.take(8)?.try_into().unwrap()), false)?,
            7 => Value::from(i16::from_le_bytes(self.take(2)?.try_into().unwrap())),
            8 => Value::from(self.i32()?),
            9 | 12 | 13 => Value::from(i64::from_le_bytes(self.take(8)?.try_into().unwrap())),
            10 => Value::from(self.u8()? as i8),
            11 => float(f32::from_le_bytes(self.take(4)?.try_into().unwrap()) as f64, true)?,
            14 => Value::from(u16::from_le_bytes(self.take(2)?.try_into().unwrap())),
            15 => Value::from(u32::from_le_bytes(self.take(4)?.try_into().unwrap())),
            16 => Value::from(u64::from_le_bytes(le(self.take(8)?))),
            17 => Value::Null,
            other => bail!("nrbf: unknown primitive type {other}"),
        })
    }
    fn class_info(&mut self) -> Result<(i32, String, Vec<String>)> {
        let id = self.i32()?;
        let name = self.string()?;
        let n = self.i32()?;
        if !(0..=100_000).contains(&n) {
            bail!("nrbf: bad member count {n}");
        }
        let names = (0..n).map(|_| self.string()).collect::<Result<Vec<_>>>()?;
        Ok((id, name, names))
    }
    fn member_types(&mut self, n: usize) -> Result<Vec<MemberType>> {
        let kinds = self.take(n)?.to_vec();
        kinds
            .iter()
            .map(|k| {
                Ok(match k {
                    0 => MemberType::Primitive(self.u8()?),
                    1 => MemberType::String,
                    2 => MemberType::Object,
                    3 => MemberType::SystemClass(self.string()?),
                    4 => {
                        let n = self.string()?;
                        MemberType::Class(n, self.i32()?)
                    }
                    5 => MemberType::ObjectArray,
                    6 => MemberType::StringArray,
                    7 => MemberType::PrimitiveArray(self.u8()?),
                    other => bail!("nrbf: unknown member type {other}"),
                })
            })
            .collect()
    }
}

fn float(f: f64, single: bool) -> Result<Value> {
    if !f.is_finite() {
        bail!("nrbf: NaN or infinity can't be shown as JSON");
    }
    let text = if single { format!("{:?}", f as f32) } else { format!("{f:?}") };
    Ok(serde_json::from_str(&text)?)
}

fn tagged(k: &str, v: Value) -> Value {
    let mut m = Map::new();
    m.insert(k.into(), v);
    Value::Object(m)
}

/// One record; a BinaryLibrary in front of it is attached as `library_before`.
fn record(r: &mut Reader, depth: usize) -> Result<Value> {
    if depth > 256 {
        bail!("nrbf: nested too deeply");
    }
    let t = r.u8()?;
    let v = match t {
        12 => {
            let id = r.i32()?;
            let name = r.string()?;
            let mut next = record(r, depth)?;
            let obj = next.as_object_mut().context("nrbf: a library must come before an object")?;
            if obj.contains_key("library_before") {
                bail!("nrbf: two libraries in a row");
            }
            obj.insert("library_before".into(), json!({"id": id, "name": name}));
            return Ok(next);
        }
        0 => json!({"$type": "header", "root": r.i32()?, "header": r.i32()?, "major": r.i32()?, "minor": r.i32()?}),
        11 => json!({"$type": "end"}),
        6 => {
            let id = r.i32()?;
            json!({"$str": r.string()?, "id": id})
        }
        9 => tagged("$ref", Value::from(r.i32()?)),
        10 => Value::Null,
        13 => json!({"$nulls": r.u8()?}),
        14 => json!({"$nulls": r.i32()?, "wide": true}),
        8 => {
            let p = r.u8()?;
            json!({"$prim": prim_name(p)?, "value": r.prim(p)?})
        }
        1 => {
            let id = r.i32()?;
            let mid = r.i32()?;
            let meta = r.meta.get(&mid).cloned().with_context(|| format!("nrbf: no metadata for class {mid}"))?;
            r.meta.insert(id, meta.clone());
            let members = members(r, &meta, depth)?;
            json!({"$type": "class", "id": id, "metadata": mid, "members": members})
        }
        2..=5 => {
            let (id, name, names) = r.class_info()?;
            let types = if t == 4 || t == 5 { Some(r.member_types(names.len())?) } else { None };
            let library = if t == 3 || t == 5 { Some(r.i32()?) } else { None };
            let meta = Meta { names, types };
            r.meta.insert(id, meta.clone());
            let members = members(r, &meta, depth)?;
            let mut o = Map::new();
            o.insert("$type".into(), json!("class"));
            o.insert("kind".into(), json!(match t {
                2 => "system_untyped",
                3 => "untyped",
                4 => "system",
                _ => "user",
            }));
            o.insert("id".into(), json!(id));
            o.insert("name".into(), json!(name));
            if let Some(l) = library {
                o.insert("library".into(), json!(l));
            }
            match &meta.types {
                Some(ts) => {
                    o.insert("types".into(), Value::Array(ts.iter().map(MemberType::to_json).collect::<Result<_>>()?));
                }
                None => {
                    o.insert("names".into(), json!(meta.names));
                }
            }
            o.insert("members".into(), members);
            Value::Object(o)
        }
        15 => {
            let id = r.i32()?;
            let n = r.i32()?;
            let p = r.u8()?;
            let values = (0..n).map(|_| r.prim(p)).collect::<Result<Vec<_>>>()?;
            json!({"$type": "array_prim", "id": id, "prim": prim_name(p)?, "values": values})
        }
        16 | 17 => {
            let id = r.i32()?;
            let n = r.i32()?;
            let items = items(r, n as i64, None, depth)?;
            json!({"$type": if t == 16 { "array_obj" } else { "array_str" }, "id": id, "items": items})
        }
        7 => {
            let id = r.i32()?;
            let kind = r.u8()?;
            let rank = r.i32()?;
            if !(1..=32).contains(&rank) {
                bail!("nrbf: bad array rank {rank}");
            }
            let lengths = (0..rank).map(|_| r.i32()).collect::<Result<Vec<_>>>()?;
            let lower = if matches!(kind, 3..=5) {
                Some((0..rank).map(|_| r.i32()).collect::<Result<Vec<_>>>()?)
            } else {
                None
            };
            let item = r.member_types(1)?.remove(0);
            let total: i64 = lengths.iter().map(|&l| l as i64).product();
            let prim = match item {
                MemberType::Primitive(p) => Some(p),
                _ => None,
            };
            let items = items(r, total, prim, depth)?;
            let mut o = json!({"$type": "array", "id": id, "kind": kind, "lengths": lengths, "item": item.to_json()?, "items": items});
            if let Some(l) = lower {
                o["lower"] = json!(l);
            }
            o
        }
        other => bail!("nrbf: record type {other} is not supported"),
    };
    Ok(v)
}

fn members(r: &mut Reader, meta: &Meta, depth: usize) -> Result<Value> {
    let mut m = Map::new();
    for (i, name) in meta.names.iter().enumerate() {
        let v = match meta.types.as_ref().map(|t| &t[i]) {
            Some(MemberType::Primitive(p)) => r.prim(*p)?,
            _ => record(r, depth + 1)?,
        };
        if m.insert(name.clone(), v).is_some() {
            bail!("nrbf: member `{name}` appears twice");
        }
    }
    Ok(Value::Object(m))
}

fn items(r: &mut Reader, total: i64, prim: Option<u8>, depth: usize) -> Result<Value> {
    if !(0..=50_000_000).contains(&total) {
        bail!("nrbf: bad array length {total}");
    }
    let mut out = vec![];
    let mut have = 0i64;
    while have < total {
        if let Some(p) = prim {
            out.push(r.prim(p)?);
            have += 1;
            continue;
        }
        let v = record(r, depth + 1)?;
        have += match v.get("$nulls").and_then(Value::as_i64) {
            Some(n) => n,
            None => 1,
        };
        out.push(v);
    }
    if have != total {
        bail!("nrbf: null run goes past the end of an array");
    }
    Ok(Value::Array(out))
}

pub fn decode(b: &[u8]) -> Result<Value> {
    let mut r = Reader { b, i: 0, meta: HashMap::new() };
    let mut records = vec![];
    loop {
        let v = record(&mut r, 0)?;
        let end = v.get("$type").and_then(Value::as_str) == Some("end");
        records.push(v);
        if end {
            break;
        }
    }
    if r.i != b.len() {
        bail!("nrbf: {} bytes after the end of the stream", b.len() - r.i);
    }
    Ok(json!({ "records": records }))
}

struct Writer {
    out: Vec<u8>,
    meta: HashMap<i32, Meta>,
}

fn int(v: &Value, what: &str) -> Result<i64> {
    match v {
        Value::Number(n) if !n.to_string().contains(['.', 'e', 'E']) => {
            n.to_string().parse::<i64>().with_context(|| format!("nrbf: {what} does not fit"))
        }
        other => bail!("nrbf: {what} must be a whole number, got {other}"),
    }
}

impl Writer {
    fn i32(&mut self, v: i32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }
    fn string(&mut self, s: &str) {
        let mut n = s.len();
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                self.out.push(b);
                break;
            }
            self.out.push(b | 0x80);
        }
        self.out.extend_from_slice(s.as_bytes());
    }
    fn prim(&mut self, t: u8, v: &Value) -> Result<()> {
        let name = prim_name(t)?;
        let num_text = || match v {
            Value::Number(n) => Ok(n.to_string()),
            other => bail!("nrbf: {name} value must be a number, got {other}"),
        };
        macro_rules! put_int {
            ($ty:ty) => {{
                let x: $ty = num_text()?.parse().with_context(|| format!("nrbf: `{v}` is not a valid {name}"))?;
                self.out.extend_from_slice(&x.to_le_bytes());
            }};
        }
        match t {
            1 => self.out.push(v.as_bool().with_context(|| format!("nrbf: Boolean value must be true or false, got {v}"))? as u8),
            2 => put_int!(u8),
            3 => {
                let s = v.as_str().context("nrbf: Char value must be text")?;
                if s.chars().count() != 1 {
                    bail!("nrbf: Char value must be one character");
                }
                self.out.extend_from_slice(s.as_bytes());
            }
            5 | 18 => self.string(v.as_str().with_context(|| format!("nrbf: {name} value must be text"))?),
            6 => put_int!(f64),
            7 => put_int!(i16),
            8 => put_int!(i32),
            9 | 12 | 13 => put_int!(i64),
            10 => put_int!(i8),
            11 => put_int!(f32),
            14 => put_int!(u16),
            15 => put_int!(u32),
            16 => put_int!(u64),
            17 => {}
            other => bail!("nrbf: unknown primitive type {other}"),
        }
        Ok(())
    }
    fn member_types(&mut self, ts: &[MemberType]) -> Result<()> {
        for t in ts {
            self.out.push(match t {
                MemberType::Primitive(_) => 0,
                MemberType::String => 1,
                MemberType::Object => 2,
                MemberType::SystemClass(_) => 3,
                MemberType::Class(..) => 4,
                MemberType::ObjectArray => 5,
                MemberType::StringArray => 6,
                MemberType::PrimitiveArray(_) => 7,
            });
        }
        for t in ts {
            match t {
                MemberType::Primitive(p) | MemberType::PrimitiveArray(p) => self.out.push(*p),
                MemberType::SystemClass(n) => self.string(n),
                MemberType::Class(n, lib) => {
                    self.string(n);
                    self.i32(*lib);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn get<'a>(o: &'a Map<String, Value>, k: &str) -> Result<&'a Value> {
    o.get(k).with_context(|| format!("nrbf: record is missing `{k}`"))
}
fn get_i32(o: &Map<String, Value>, k: &str) -> Result<i32> {
    Ok(int(get(o, k)?, k)? as i32)
}

fn write_record(w: &mut Writer, v: &Value) -> Result<()> {
    let o = match v {
        Value::Null => {
            w.out.push(10);
            return Ok(());
        }
        Value::Object(o) => o,
        other => bail!("nrbf: expected a record, got {other}"),
    };
    if let Some(lib) = o.get("library_before") {
        let l = lib.as_object().context("nrbf: library_before must be {id, name}")?;
        w.out.push(12);
        w.i32(get_i32(l, "id")?);
        w.string(get(l, "name")?.as_str().context("nrbf: library name must be text")?);
    }
    if let Some(s) = o.get("$str") {
        w.out.push(6);
        w.i32(get_i32(o, "id")?);
        w.string(s.as_str().context("nrbf: $str must be text")?);
        return Ok(());
    }
    if let Some(r) = o.get("$ref") {
        w.out.push(9);
        w.i32(int(r, "$ref")? as i32);
        return Ok(());
    }
    if let Some(n) = o.get("$nulls") {
        let n = int(n, "$nulls")?;
        if o.get("wide").and_then(Value::as_bool) == Some(true) {
            w.out.push(14);
            w.i32(n as i32);
        } else {
            w.out.push(13);
            w.out.push(u8::try_from(n).context("nrbf: $nulls over 255 needs wide")?);
        }
        return Ok(());
    }
    if let Some(p) = o.get("$prim") {
        let p = prim_code(p.as_str().context("nrbf: $prim must name a type")?)?;
        w.out.push(8);
        w.out.push(p);
        w.prim(p, get(o, "value")?)?;
        return Ok(());
    }
    let ty = get(o, "$type")?.as_str().context("nrbf: $type must be text")?;
    match ty {
        "header" => {
            w.out.push(0);
            for k in ["root", "header", "major", "minor"] {
                let x = get_i32(o, k)?;
                w.i32(x);
            }
        }
        "end" => w.out.push(11),
        "class" => {
            let id = get_i32(o, "id")?;
            let members = get(o, "members")?.as_object().context("nrbf: members must be an object")?;
            let meta = if let Some(mid) = o.get("metadata") {
                let mid = int(mid, "metadata")? as i32;
                let meta = w.meta.get(&mid).cloned().with_context(|| format!("nrbf: no class {mid} written before"))?;
                w.out.push(1);
                w.i32(id);
                w.i32(mid);
                meta
            } else {
                let kind = get(o, "kind")?.as_str().context("nrbf: kind must be text")?;
                let code = match kind {
                    "system_untyped" => 2,
                    "untyped" => 3,
                    "system" => 4,
                    "user" => 5,
                    other => bail!("nrbf: unknown class kind `{other}`"),
                };
                let names: Vec<String> = members.keys().cloned().collect();
                let types = if code >= 4 {
                    let ts = get(o, "types")?.as_array().context("nrbf: types must be a list")?;
                    if ts.len() != names.len() {
                        bail!("nrbf: class {id} has {} members but {} types", names.len(), ts.len());
                    }
                    Some(ts.iter().map(MemberType::from_json).collect::<Result<Vec<_>>>()?)
                } else {
                    None
                };
                w.out.push(code);
                w.i32(id);
                w.string(get(o, "name")?.as_str().context("nrbf: class name must be text")?);
                w.i32(names.len() as i32);
                for n in &names {
                    w.string(n);
                }
                if let Some(ts) = &types {
                    w.member_types(ts)?;
                }
                if code == 3 || code == 5 {
                    w.i32(get_i32(o, "library")?);
                }
                Meta { names, types }
            };
            w.meta.insert(id, meta.clone());
            if members.len() != meta.names.len() {
                bail!("nrbf: class {id} must keep its {} members", meta.names.len());
            }
            for (i, name) in meta.names.iter().enumerate() {
                let v = members.get(name).with_context(|| format!("nrbf: class {id} is missing member `{name}`"))?;
                match meta.types.as_ref().map(|t| &t[i]) {
                    Some(MemberType::Primitive(p)) => w.prim(*p, v)?,
                    _ => write_record(w, v)?,
                }
            }
        }
        "array_prim" => {
            let p = prim_code(get(o, "prim")?.as_str().context("nrbf: prim must name a type")?)?;
            let values = get(o, "values")?.as_array().context("nrbf: values must be a list")?;
            w.out.push(15);
            w.i32(get_i32(o, "id")?);
            w.i32(values.len() as i32);
            w.out.push(p);
            for x in values {
                w.prim(p, x)?;
            }
        }
        "array_obj" | "array_str" => {
            let items = get(o, "items")?.as_array().context("nrbf: items must be a list")?;
            w.out.push(if ty == "array_obj" { 16 } else { 17 });
            w.i32(get_i32(o, "id")?);
            w.i32(count(items)? as i32);
            for x in items {
                write_record(w, x)?;
            }
        }
        "array" => {
            let kind = int(get(o, "kind")?, "kind")? as u8;
            let lengths = get(o, "lengths")?.as_array().context("nrbf: lengths must be a list")?;
            let item = MemberType::from_json(get(o, "item")?)?;
            let items = get(o, "items")?.as_array().context("nrbf: items must be a list")?;
            w.out.push(7);
            w.i32(get_i32(o, "id")?);
            w.out.push(kind);
            w.i32(lengths.len() as i32);
            let mut total = 1i64;
            for l in lengths {
                let l = int(l, "lengths")?;
                total *= l;
                w.i32(l as i32);
            }
            if matches!(kind, 3..=5) {
                for l in get(o, "lower")?.as_array().context("nrbf: lower must be a list")? {
                    w.i32(int(l, "lower")? as i32);
                }
            }
            w.member_types(std::slice::from_ref(&item))?;
            let prim = match item {
                MemberType::Primitive(p) => Some(p),
                _ => None,
            };
            let have = if prim.is_some() { items.len() as i64 } else { count(items)? };
            if have != total {
                bail!("nrbf: array {} has {have} items but its lengths say {total}", get_i32(o, "id")?);
            }
            for x in items {
                match prim {
                    Some(p) => w.prim(p, x)?,
                    None => write_record(w, x)?,
                }
            }
        }
        other => bail!("nrbf: unknown record type `{other}`"),
    }
    Ok(())
}

fn count(items: &[Value]) -> Result<i64> {
    items.iter().map(|x| match x.get("$nulls") {
        Some(n) => int(n, "$nulls"),
        None => Ok(1),
    }).sum()
}

pub fn encode(v: &Value) -> Result<Vec<u8>> {
    let records = v.get("records").and_then(Value::as_array).context("nrbf: expected {\"records\": [...]}")?;
    let mut w = Writer { out: vec![], meta: HashMap::new() };
    for r in records {
        write_record(&mut w, r)?;
    }
    Ok(w.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream like `BinaryFormatter.Serialize(new Save { coins = 5, name = "x",
    /// ratio = 0.5f, list = new int[] {1, 2}, other = same object twice })`.
    fn sample() -> Vec<u8> {
        let mut b = vec![0u8];
        for x in [1i32, -1, 1, 0] {
            b.extend(x.to_le_bytes());
        }
        b.push(12);
        b.extend(2i32.to_le_bytes());
        b.push(3);
        b.extend(b"Lib");
        b.push(5);
        b.extend(1i32.to_le_bytes());
        b.push(4);
        b.extend(b"Save");
        b.extend(5i32.to_le_bytes());
        for n in ["coins", "name", "ratio", "list", "pos"] {
            b.push(n.len() as u8);
            b.extend(n.as_bytes());
        }
        b.extend([0, 1, 0, 7, 4]);
        b.extend([8, 11, 8]);
        b.push(3);
        b.extend(b"Pos");
        b.extend(2i32.to_le_bytes());
        b.extend(2i32.to_le_bytes());
        b.extend(5i32.to_le_bytes());
        b.extend([6]);
        b.extend(3i32.to_le_bytes());
        b.push(1);
        b.extend(b"x");
        b.extend(0.5f32.to_le_bytes());
        b.push(9);
        b.extend(4i32.to_le_bytes());
        b.push(5);
        b.extend(5i32.to_le_bytes());
        b.push(3);
        b.extend(b"Pos");
        b.extend(1i32.to_le_bytes());
        b.push(1);
        b.extend(b"x");
        b.push(0);
        b.push(11);
        b.extend(2i32.to_le_bytes());
        b.extend(1.25f32.to_le_bytes());
        b.push(15);
        b.extend(4i32.to_le_bytes());
        b.extend(2i32.to_le_bytes());
        b.push(8);
        b.extend(1i32.to_le_bytes());
        b.extend(2i32.to_le_bytes());
        b.push(16);
        b.extend(6i32.to_le_bytes());
        b.extend(3i32.to_le_bytes());
        b.push(13);
        b.push(2);
        b.push(1);
        b.extend(7i32.to_le_bytes());
        b.extend(5i32.to_le_bytes());
        b.extend(0.0f32.to_le_bytes());
        b.push(11);
        b
    }

    #[test]
    fn roundtrip_and_values() {
        let b = sample();
        let v = decode(&b).unwrap();
        assert_eq!(encode(&v).unwrap(), b);
        let save = &v["records"][1];
        assert_eq!(save["library_before"]["name"], "Lib");
        assert_eq!(save["members"]["coins"], 5);
        assert_eq!(save["members"]["ratio"].to_string(), "0.5");
        assert_eq!(save["members"]["list"]["$ref"], 4);
        assert_eq!(save["members"]["pos"]["members"]["x"].to_string(), "1.25");
        assert_eq!(v["records"][2]["values"], json!([1, 2]));
        assert_eq!(v["records"][3]["items"][0]["$nulls"], 2);
        assert_eq!(v["records"][3]["items"][1]["metadata"], 5);
    }

    #[test]
    fn edits_encode() {
        let mut v = decode(&sample()).unwrap();
        v["records"][1]["members"]["coins"] = json!(999);
        v["records"][1]["members"]["ratio"] = json!(0.1);
        v["records"][1]["members"]["name"]["$str"] = json!("longer name");
        let back = decode(&encode(&v).unwrap()).unwrap();
        assert_eq!(back["records"][1]["members"]["coins"], 999);
        assert_eq!(back["records"][1]["members"]["ratio"].to_string(), "0.1");
        assert_eq!(back["records"][1]["members"]["name"]["$str"], "longer name");
        v["records"][1]["members"]["coins"] = json!(1.5);
        assert!(encode(&v).is_err());
        v["records"][1]["members"]["coins"] = json!(5_000_000_000i64);
        assert!(encode(&v).is_err());
    }
}
