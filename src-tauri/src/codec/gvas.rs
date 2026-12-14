//! Unreal Engine `.sav` files (GVAS, bytes -> json), UE 4 and UE 5,
//! including the 5.4+ property tags with complete type names.
//!
//! JSON form: `{"header": {...}, "properties": {...}, "tail": base64}`.
//! Each property is an object with its `type` and a `value`, plus the tag
//! details its type needs. Before UE 5.4 those are `struct`, `enum`,
//! `inner`, `key_type` and `value_type`; from 5.4 the `type` itself holds
//! the whole type, written `ArrayProperty(StructProperty(Slot(/Game/Slot)))`.
//! A property this codec can't read is kept as `raw` (base64 of its bytes),
//! so the file still comes back byte for byte.
//!
//! Strings: `null` is an empty string with no terminator; text that isn't
//! stored the way Unreal would store it is wrapped as `{"utf16": ...}` or
//! `{"latin1": ...}`. Vectors and rotators are doubles from UE 5.0 on.

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Map, Value};

const MAGIC: &[u8; 4] = b"GVAS";
const MAX_DEPTH: usize = 64;
const UE5_LARGE_WORLD_COORDINATES: i32 = 1004;
const UE5_PROPERTY_TAG_EXTENSIONS: i32 = 1011;
const UE5_PROPERTY_TAG_COMPLETE_TYPE_NAME: i32 = 1012;

#[derive(Clone, Copy)]
struct Ctx {
    /// vectors and rotators are doubles
    lwc: bool,
    /// tags carry a property-extensions byte (5.4)
    ext: bool,
    /// tags carry the complete type name and a flags byte (5.4)
    v2: bool,
}

impl Ctx {
    fn new(ue5: i32) -> Ctx {
        Ctx {
            lwc: ue5 >= UE5_LARGE_WORLD_COORDINATES,
            ext: ue5 >= UE5_PROPERTY_TAG_EXTENSIONS,
            v2: ue5 >= UE5_PROPERTY_TAG_COMPLETE_TYPE_NAME,
        }
    }
}

// ---------------------------------------------------------------- reading

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.b.len()).context("gvas: unexpected end of data")?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.arr()?))
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    fn count(&mut self) -> Result<usize> {
        let n = self.i32()?;
        if n < 0 || n as usize > self.b.len() - self.i {
            bail!("gvas: bad count {n}");
        }
        Ok(n as usize)
    }
    /// FString as JSON (see the module docs).
    fn fstring(&mut self) -> Result<Value> {
        let n = self.i32()?;
        if n == 0 {
            return Ok(Value::Null);
        }
        if n > 0 {
            let s = self.take(n as usize)?;
            let (body, nul) = s.split_at(s.len() - 1);
            if nul != [0] {
                bail!("gvas: string without its terminator");
            }
            let text: String = body.iter().map(|&c| c as char).collect();
            return Ok(if body.iter().all(|&c| c < 0x80) { Value::String(text) } else { json!({ "latin1": text }) });
        }
        let units = n.checked_neg().context("gvas: bad string length")? as usize;
        let s = self.take(units.checked_mul(2).context("gvas: bad string length")?)?;
        let mut u: Vec<u16> = s.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        if u.pop() != Some(0) {
            bail!("gvas: string without its terminator");
        }
        let text = String::from_utf16(&u).context("gvas: string is not valid UTF-16")?;
        Ok(if text.chars().all(|c| (c as u32) < 0x80) { json!({ "utf16": text }) } else { Value::String(text) })
    }
    /// A name: plain ASCII text, not empty.
    fn name(&mut self) -> Result<String> {
        match self.fstring()? {
            Value::String(s) if !s.is_empty() => Ok(s),
            other => bail!("gvas: expected a name, got {other}"),
        }
    }
    fn guid(&mut self) -> Result<String> {
        Ok(hex(self.take(16)?))
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str, n: usize) -> Result<Vec<u8>> {
    if s.len() != n * 2 || !s.is_ascii() {
        bail!("gvas: `{s}` is not {n} bytes of hex");
    }
    (0..n).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| anyhow!("gvas: `{s}` is not hex"))).collect()
}

fn put_fstring(out: &mut Vec<u8>, v: &Value) -> Result<()> {
    let (text, wide) = match v {
        Value::Null => {
            out.extend_from_slice(&0i32.to_le_bytes());
            return Ok(());
        }
        Value::String(s) => (s.as_str(), !s.chars().all(|c| (c as u32) < 0x80)),
        Value::Object(o) if o.len() == 1 && o.get("utf16").is_some_and(Value::is_string) => (o["utf16"].as_str().unwrap(), true),
        Value::Object(o) if o.len() == 1 && o.get("latin1").is_some_and(Value::is_string) => (o["latin1"].as_str().unwrap(), false),
        other => bail!("gvas: {other} is not a string"),
    };
    if wide {
        let u: Vec<u16> = text.encode_utf16().chain([0]).collect();
        out.extend_from_slice(&(-(u.len() as i32)).to_le_bytes());
        for x in u {
            out.extend_from_slice(&x.to_le_bytes());
        }
    } else {
        let b: Vec<u8> = text
            .chars()
            .map(|c| u8::try_from(c as u32).map_err(|_| anyhow!("gvas: {c:?} needs a UTF-16 string")))
            .collect::<Result<_>>()?;
        out.extend_from_slice(&(b.len() as i32 + 1).to_le_bytes());
        out.extend_from_slice(&b);
        out.push(0);
    }
    Ok(())
}

fn put_name(out: &mut Vec<u8>, s: &str) -> Result<()> {
    if s.is_empty() || !s.is_ascii() {
        bail!("gvas: `{s}` can't be a name");
    }
    put_fstring(out, &Value::String(s.to_string()))
}

fn f32v(x: f32) -> Result<Value> {
    if !x.is_finite() {
        bail!("gvas: NaN or infinity");
    }
    Ok(serde_json::from_str(&format!("{x:?}"))?)
}

fn f64v(x: f64) -> Result<Value> {
    if !x.is_finite() {
        bail!("gvas: NaN or infinity");
    }
    Ok(serde_json::from_str(&format!("{x:?}"))?)
}

fn num(v: &Value) -> Result<f64> {
    v.as_f64().ok_or_else(|| anyhow!("gvas: {v} is not a number"))
}

fn int<T: TryFrom<i128>>(v: &Value) -> Result<T> {
    let n = v.as_i64().map(i128::from).or_else(|| v.as_u64().map(i128::from)).ok_or_else(|| anyhow!("gvas: {v} is not a whole number"))?;
    T::try_from(n).map_err(|_| anyhow!("gvas: {n} is out of range"))
}

// ------------------------------------------------------------------ types

/// What a property holds, from its tag (classic) or its type name (5.4+).
#[derive(Clone, Debug, Default)]
struct Ty {
    name: String,
    struct_name: Option<String>,
    enum_name: Option<String>,
    inner: Option<Box<Ty>>,
    key: Option<Box<Ty>>,
    value: Option<Box<Ty>>,
}

impl Ty {
    fn plain(name: &str) -> Ty {
        Ty { name: name.to_string(), ..Default::default() }
    }
}

/// A 5.4+ type name: a name with nested parameters.
#[derive(Clone, Debug)]
struct Node {
    name: String,
    kids: Vec<Node>,
}

fn read_node(r: &mut Reader, depth: usize) -> Result<Node> {
    if depth > MAX_DEPTH {
        bail!("gvas: type name nested too deeply");
    }
    let name = r.name()?;
    if name.contains(['(', ')', ',']) {
        bail!("gvas: type name `{name}` can't be shown");
    }
    let n = r.count()?;
    let kids = (0..n).map(|_| read_node(r, depth + 1)).collect::<Result<_>>()?;
    Ok(Node { name, kids })
}

fn write_node(out: &mut Vec<u8>, n: &Node) -> Result<()> {
    put_name(out, &n.name)?;
    out.extend_from_slice(&(n.kids.len() as i32).to_le_bytes());
    n.kids.iter().try_for_each(|k| write_node(out, k))
}

fn node_text(n: &Node) -> String {
    if n.kids.is_empty() {
        n.name.clone()
    } else {
        format!("{}({})", n.name, n.kids.iter().map(node_text).collect::<Vec<_>>().join(","))
    }
}

fn parse_node(s: &str) -> Result<Node> {
    fn go(s: &[u8], i: &mut usize, depth: usize) -> Result<Node> {
        if depth > MAX_DEPTH {
            bail!("gvas: type nested too deeply");
        }
        let start = *i;
        while *i < s.len() && !matches!(s[*i], b'(' | b')' | b',') {
            *i += 1;
        }
        let name = std::str::from_utf8(&s[start..*i])?.to_string();
        if name.is_empty() {
            bail!("gvas: empty name in a type");
        }
        let mut kids = vec![];
        if *i < s.len() && s[*i] == b'(' {
            *i += 1;
            loop {
                kids.push(go(s, i, depth + 1)?);
                match s.get(*i) {
                    Some(b',') => *i += 1,
                    Some(b')') => {
                        *i += 1;
                        break;
                    }
                    _ => bail!("gvas: unbalanced type"),
                }
            }
        }
        Ok(Node { name, kids })
    }
    let mut i = 0;
    let n = go(s.as_bytes(), &mut i, 0)?;
    if i != s.len() {
        bail!("gvas: `{s}` is not a type");
    }
    Ok(n)
}

fn ty_of_node(n: &Node) -> Ty {
    let mut t = Ty::plain(&n.name);
    let kid = |i: usize| n.kids.get(i);
    match n.name.as_str() {
        "StructProperty" => t.struct_name = kid(0).map(|k| k.name.clone()),
        "ByteProperty" | "EnumProperty" => t.enum_name = kid(0).map(|k| k.name.clone()),
        "ArrayProperty" | "SetProperty" | "OptionalProperty" => t.inner = kid(0).map(|k| Box::new(ty_of_node(k))),
        "MapProperty" => {
            t.key = kid(0).map(|k| Box::new(ty_of_node(k)));
            t.value = kid(1).map(|k| Box::new(ty_of_node(k)));
        }
        _ => {}
    }
    t
}

/// The classic tag details in `p` as a type.
fn ty_of_tag(p: &Map<String, Value>) -> Ty {
    let s = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string);
    let mut t = Ty::plain(&s("type").unwrap_or_default());
    t.struct_name = s("struct");
    t.enum_name = s("enum");
    t.inner = s("inner").map(|x| Box::new(Ty::plain(&x)));
    t.key = s("key_type").map(|x| Box::new(Ty::plain(&x)));
    t.value = s("value_type").map(|x| Box::new(Ty::plain(&x)));
    t
}

// ---------------------------------------------------------------- structs

#[derive(Clone, Copy)]
enum Kind {
    F32,
    F64,
    U8,
    I32,
}

impl Kind {
    fn size(self) -> usize {
        match self {
            Kind::F32 | Kind::I32 => 4,
            Kind::F64 => 8,
            Kind::U8 => 1,
        }
    }
}

/// Structs Unreal writes as plain binary: their fields and number kind.
fn known_struct(name: &str, ctx: Ctx) -> Option<(&'static [&'static str], Kind)> {
    let lwc = if ctx.lwc { Kind::F64 } else { Kind::F32 };
    Some(match name {
        "Vector" => (&["x", "y", "z"], lwc),
        "Vector2D" => (&["x", "y"], lwc),
        "Vector4" | "Quat" | "Plane" => (&["x", "y", "z", "w"], lwc),
        "Rotator" => (&["pitch", "yaw", "roll"], lwc),
        "Vector3f" => (&["x", "y", "z"], Kind::F32),
        "LinearColor" => (&["r", "g", "b", "a"], Kind::F32),
        "Color" => (&["b", "g", "r", "a"], Kind::U8),
        "IntPoint" => (&["x", "y"], Kind::I32),
        "IntVector" => (&["x", "y", "z"], Kind::I32),
        _ => return None,
    })
}

fn read_struct(r: &mut Reader, name: Option<&str>, size: Option<usize>, ctx: Ctx, depth: usize) -> Result<Value> {
    if let Some(name) = name {
        if let Some((fields, kind)) = known_struct(name, ctx) {
            if size.is_none_or(|s| s == fields.len() * kind.size()) {
                let mut m = Map::new();
                for f in fields {
                    let v = match kind {
                        Kind::F32 => f32v(f32::from_le_bytes(r.arr()?))?,
                        Kind::F64 => f64v(f64::from_le_bytes(r.arr()?))?,
                        Kind::U8 => json!(r.u8()?),
                        Kind::I32 => json!(r.i32()?),
                    };
                    m.insert(f.to_string(), v);
                }
                return Ok(Value::Object(m));
            }
        }
        match name {
            "Guid" if size.is_none_or(|s| s == 16) => return Ok(Value::String(r.guid()?)),
            "DateTime" | "Timespan" if size.is_none_or(|s| s == 8) => return Ok(json!(i64::from_le_bytes(r.arr()?))),
            _ => {}
        }
    }
    Ok(Value::Object(read_props(r, ctx, depth + 1)?))
}

fn write_struct(out: &mut Vec<u8>, v: &Value, name: Option<&str>, ctx: Ctx, depth: usize) -> Result<()> {
    if let Some(name) = name {
        if let Some((fields, kind)) = known_struct(name, ctx) {
            if v.as_object().is_some_and(|o| o.len() == fields.len() && fields.iter().all(|f| o.contains_key(*f))) {
                for f in fields {
                    let x = &v[*f];
                    match kind {
                        Kind::F32 => out.extend_from_slice(&(num(x)? as f32).to_le_bytes()),
                        Kind::F64 => out.extend_from_slice(&num(x)?.to_le_bytes()),
                        Kind::U8 => out.push(int::<u8>(x)?),
                        Kind::I32 => out.extend_from_slice(&int::<i32>(x)?.to_le_bytes()),
                    }
                }
                return Ok(());
            }
        }
        match name {
            "Guid" if v.is_string() => {
                out.extend_from_slice(&unhex(v.as_str().unwrap(), 16)?);
                return Ok(());
            }
            "DateTime" | "Timespan" if v.is_number() => {
                out.extend_from_slice(&int::<i64>(v)?.to_le_bytes());
                return Ok(());
            }
            _ => {}
        }
    }
    let m = v.as_object().ok_or_else(|| anyhow!("gvas: struct value must be an object of properties"))?;
    write_props(out, m, ctx, depth + 1)
}

// ----------------------------------------------------------------- values

/// One element of an array, set or map (no tag of its own).
fn read_elem(r: &mut Reader, t: &Ty, ctx: Ctx, depth: usize) -> Result<Value> {
    Ok(match t.name.as_str() {
        "IntProperty" => json!(r.i32()?),
        "Int64Property" => json!(i64::from_le_bytes(r.arr()?)),
        "UInt32Property" => json!(r.u32()?),
        "UInt64Property" => json!(u64::from_le_bytes(r.arr()?)),
        "Int16Property" => json!(i16::from_le_bytes(r.arr()?)),
        "UInt16Property" => json!(r.u16()?),
        "Int8Property" => json!(r.u8()? as i8),
        "ByteProperty" if t.enum_name.as_deref().is_none_or(|e| e == "None") => json!(r.u8()?),
        "ByteProperty" => r.fstring()?,
        "FloatProperty" => f32v(f32::from_le_bytes(r.arr()?))?,
        "DoubleProperty" => f64v(f64::from_le_bytes(r.arr()?))?,
        "BoolProperty" => match r.u8()? {
            0 => json!(false),
            1 => json!(true),
            x => bail!("gvas: boolean byte {x}"),
        },
        "StrProperty" | "NameProperty" | "ObjectProperty" | "EnumProperty" | "ClassProperty" => r.fstring()?,
        "SoftObjectProperty" | "SoftClassProperty" => json!([r.fstring()?, r.fstring()?]),
        "StructProperty" => read_struct(r, t.struct_name.as_deref(), None, ctx, depth)?,
        other => bail!("gvas: can't read {other} elements"),
    })
}

fn write_elem(out: &mut Vec<u8>, t: &Ty, v: &Value, ctx: Ctx, depth: usize) -> Result<()> {
    match t.name.as_str() {
        "IntProperty" => out.extend_from_slice(&int::<i32>(v)?.to_le_bytes()),
        "Int64Property" => out.extend_from_slice(&int::<i64>(v)?.to_le_bytes()),
        "UInt32Property" => out.extend_from_slice(&int::<u32>(v)?.to_le_bytes()),
        "UInt64Property" => out.extend_from_slice(&int::<u64>(v)?.to_le_bytes()),
        "Int16Property" => out.extend_from_slice(&int::<i16>(v)?.to_le_bytes()),
        "UInt16Property" => out.extend_from_slice(&int::<u16>(v)?.to_le_bytes()),
        "Int8Property" => out.push(int::<i8>(v)? as u8),
        "ByteProperty" if v.is_number() => out.push(int::<u8>(v)?),
        "ByteProperty" => put_fstring(out, v)?,
        "FloatProperty" => out.extend_from_slice(&(num(v)? as f32).to_le_bytes()),
        "DoubleProperty" => out.extend_from_slice(&num(v)?.to_le_bytes()),
        "BoolProperty" => out.push(v.as_bool().ok_or_else(|| anyhow!("gvas: {v} is not true or false"))? as u8),
        "StrProperty" | "NameProperty" | "ObjectProperty" | "EnumProperty" | "ClassProperty" => put_fstring(out, v)?,
        "SoftObjectProperty" | "SoftClassProperty" => {
            let a = v.as_array().filter(|a| a.len() == 2).ok_or_else(|| anyhow!("gvas: soft object must be [path, sub path]"))?;
            put_fstring(out, &a[0])?;
            put_fstring(out, &a[1])?;
        }
        "StructProperty" => write_struct(out, v, t.struct_name.as_deref(), ctx, depth)?,
        other => bail!("gvas: can't write {other} elements"),
    }
    Ok(())
}

/// The value part of a property. A classic struct array's inner tag goes
/// into `p` as `inner_tag`.
fn read_value(r: &mut Reader, t: &Ty, p: &mut Map<String, Value>, size: usize, ctx: Ctx, depth: usize) -> Result<Value> {
    Ok(match t.name.as_str() {
        "BoolProperty" => {
            if size != 0 {
                bail!("gvas: boolean with a value");
            }
            Value::Null
        }
        "ByteProperty" if size != 1 || t.enum_name.as_deref().is_some_and(|e| e != "None") => r.fstring()?,
        "StructProperty" => read_struct(r, t.struct_name.as_deref(), Some(size), ctx, depth)?,
        "ArrayProperty" => {
            let inner = t.inner.as_deref().cloned().unwrap_or_default();
            let n = r.count()?;
            match inner.name.as_str() {
                "StructProperty" if !ctx.v2 => {
                    let mut tag = Map::new();
                    tag.insert("name".into(), json!(r.name()?));
                    if r.name()? != "StructProperty" {
                        bail!("gvas: struct array without a struct tag");
                    }
                    let inner_size = r.i32()?;
                    let index = r.i32()?;
                    let sname = r.name()?;
                    tag.insert("struct".into(), json!(sname));
                    let sg = r.guid()?;
                    if sg != "0".repeat(32) {
                        tag.insert("struct_guid".into(), json!(sg));
                    }
                    if r.u8()? != 0 {
                        tag.insert("guid".into(), json!(r.guid()?));
                    }
                    if ctx.ext && r.u8()? != 0 {
                        bail!("gvas: property extensions aren't supported");
                    }
                    if index != 0 {
                        tag.insert("index".into(), json!(index));
                    }
                    let start = r.i;
                    let items = (0..n).map(|_| read_struct(r, Some(&sname), None, ctx, depth)).collect::<Result<Vec<_>>>()?;
                    if r.i - start != inner_size as usize {
                        bail!("gvas: struct array size does not match");
                    }
                    p.insert("inner_tag".into(), Value::Object(tag));
                    Value::Array(items)
                }
                "ByteProperty" if inner.enum_name.as_deref().is_none_or(|e| e == "None") => Value::String(STANDARD.encode(r.take(n)?)),
                _ => Value::Array((0..n).map(|_| read_elem(r, &inner, ctx, depth)).collect::<Result<_>>()?),
            }
        }
        "SetProperty" => {
            let inner = t.inner.as_deref().cloned().unwrap_or_default();
            if r.i32()? != 0 {
                bail!("gvas: set with removed entries");
            }
            let n = r.count()?;
            Value::Array((0..n).map(|_| read_elem(r, &inner, ctx, depth)).collect::<Result<_>>()?)
        }
        "MapProperty" => {
            let kt = t.key.as_deref().cloned().unwrap_or_default();
            let vt = t.value.as_deref().cloned().unwrap_or_default();
            if r.i32()? != 0 {
                bail!("gvas: map with removed entries");
            }
            let n = r.count()?;
            let mut pairs = vec![];
            for _ in 0..n {
                let k = read_elem(r, &kt, ctx, depth)?;
                let v = read_elem(r, &vt, ctx, depth)?;
                pairs.push(json!([k, v]));
            }
            Value::Array(pairs)
        }
        _ => read_elem(r, t, ctx, depth)?,
    })
}

fn write_value(out: &mut Vec<u8>, t: &Ty, p: &Map<String, Value>, v: &Value, ctx: Ctx, depth: usize) -> Result<()> {
    match t.name.as_str() {
        "BoolProperty" => {}
        "StructProperty" => write_struct(out, v, t.struct_name.as_deref(), ctx, depth)?,
        "ArrayProperty" => {
            let inner = t.inner.as_deref().cloned().unwrap_or_default();
            if inner.name == "ByteProperty" && v.is_string() {
                let b = STANDARD.decode(v.as_str().unwrap()).map_err(|_| anyhow!("gvas: byte array is not base64"))?;
                out.extend_from_slice(&(b.len() as i32).to_le_bytes());
                out.extend_from_slice(&b);
                return Ok(());
            }
            let items = v.as_array().ok_or_else(|| anyhow!("gvas: array value must be a list"))?;
            out.extend_from_slice(&(items.len() as i32).to_le_bytes());
            if inner.name == "StructProperty" && !ctx.v2 {
                let tag = p.get("inner_tag").and_then(Value::as_object).ok_or_else(|| anyhow!("gvas: struct array needs `inner_tag`"))?;
                let sname = tag.get("struct").and_then(Value::as_str).ok_or_else(|| anyhow!("gvas: `inner_tag` needs `struct`"))?;
                let mut body = vec![];
                for it in items {
                    write_struct(&mut body, it, Some(sname), ctx, depth)?;
                }
                put_name(out, tag.get("name").and_then(Value::as_str).ok_or_else(|| anyhow!("gvas: `inner_tag` needs `name`"))?)?;
                put_name(out, "StructProperty")?;
                out.extend_from_slice(&(body.len() as i32).to_le_bytes());
                out.extend_from_slice(&tag.get("index").map(int::<i32>).transpose()?.unwrap_or(0).to_le_bytes());
                put_name(out, sname)?;
                out.extend_from_slice(&tag.get("struct_guid").and_then(Value::as_str).map(|g| unhex(g, 16)).transpose()?.unwrap_or(vec![0; 16]));
                match tag.get("guid").and_then(Value::as_str) {
                    Some(g) => {
                        out.push(1);
                        out.extend_from_slice(&unhex(g, 16)?);
                    }
                    None => out.push(0),
                }
                if ctx.ext {
                    out.push(0);
                }
                out.extend_from_slice(&body);
            } else {
                for it in items {
                    write_elem(out, &inner, it, ctx, depth)?;
                }
            }
        }
        "SetProperty" => {
            let inner = t.inner.as_deref().cloned().unwrap_or_default();
            let items = v.as_array().ok_or_else(|| anyhow!("gvas: set value must be a list"))?;
            out.extend_from_slice(&0i32.to_le_bytes());
            out.extend_from_slice(&(items.len() as i32).to_le_bytes());
            for it in items {
                write_elem(out, &inner, it, ctx, depth)?;
            }
        }
        "MapProperty" => {
            let kt = t.key.as_deref().cloned().unwrap_or_default();
            let vt = t.value.as_deref().cloned().unwrap_or_default();
            let pairs = v.as_array().ok_or_else(|| anyhow!("gvas: map value must be a list of [key, value]"))?;
            out.extend_from_slice(&0i32.to_le_bytes());
            out.extend_from_slice(&(pairs.len() as i32).to_le_bytes());
            for pair in pairs {
                let kv = pair.as_array().filter(|a| a.len() == 2).ok_or_else(|| anyhow!("gvas: map entries must be [key, value]"))?;
                write_elem(out, &kt, &kv[0], ctx, depth)?;
                write_elem(out, &vt, &kv[1], ctx, depth)?;
            }
        }
        _ => write_elem(out, t, v, ctx, depth)?,
    }
    Ok(())
}

// ------------------------------------------------------------- properties

const FLAG_INDEX: u8 = 0x01;
const FLAG_GUID: u8 = 0x02;
const FLAG_EXT: u8 = 0x04;
const FLAG_NATIVE: u8 = 0x08;
const FLAG_TRUE: u8 = 0x10;
const FLAG_SKIPPED: u8 = 0x20;

fn read_props(r: &mut Reader, ctx: Ctx, depth: usize) -> Result<Map<String, Value>> {
    if depth > MAX_DEPTH {
        bail!("gvas: properties nested too deeply");
    }
    let mut m = Map::new();
    loop {
        let name = r.name()?;
        if name == "None" {
            return Ok(m);
        }
        let mut p = Map::new();
        let (t, size, index) = if ctx.v2 {
            let node = read_node(r, 0)?;
            p.insert("type".into(), json!(node_text(&node)));
            let size = r.i32()?;
            let flags = r.u8()?;
            if flags & !(FLAG_INDEX | FLAG_GUID | FLAG_EXT | FLAG_NATIVE | FLAG_TRUE | FLAG_SKIPPED) != 0 {
                bail!("gvas: unknown tag flags {flags:#x}");
            }
            let index = if flags & FLAG_INDEX != 0 { r.i32()? } else { 0 };
            if flags & FLAG_GUID != 0 {
                p.insert("guid".into(), json!(r.guid()?));
            }
            if flags & FLAG_EXT != 0 {
                let e = r.u8()?;
                if e != 0 {
                    bail!("gvas: property extensions aren't supported");
                }
                p.insert("ext".into(), json!(0));
            }
            if flags & FLAG_NATIVE != 0 {
                p.insert("native".into(), json!(true));
            }
            if flags & FLAG_SKIPPED != 0 {
                p.insert("skipped".into(), json!(true));
            }
            if node.name == "BoolProperty" {
                p.insert("value".into(), json!(flags & FLAG_TRUE != 0));
            } else if flags & FLAG_TRUE != 0 {
                bail!("gvas: `{name}` is marked true but isn't a boolean");
            }
            (ty_of_node(&node), size, index)
        } else {
            let ty = r.name()?;
            p.insert("type".into(), json!(ty));
            let size = r.i32()?;
            let index = r.i32()?;
            match ty.as_str() {
                "StructProperty" => {
                    p.insert("struct".into(), json!(r.name()?));
                    let g = r.guid()?;
                    if g != "0".repeat(32) {
                        p.insert("struct_guid".into(), json!(g));
                    }
                }
                "BoolProperty" => match r.u8()? {
                    b @ (0 | 1) => {
                        p.insert("value".into(), json!(b == 1));
                    }
                    b => {
                        p.insert("bool_byte".into(), json!(b));
                    }
                },
                "ByteProperty" | "EnumProperty" => {
                    p.insert("enum".into(), json!(r.name()?));
                }
                "ArrayProperty" | "SetProperty" => {
                    p.insert("inner".into(), json!(r.name()?));
                }
                "MapProperty" => {
                    p.insert("key_type".into(), json!(r.name()?));
                    p.insert("value_type".into(), json!(r.name()?));
                }
                _ => {}
            }
            if r.u8()? != 0 {
                p.insert("guid".into(), json!(r.guid()?));
            }
            if ctx.ext && r.u8()? != 0 {
                bail!("gvas: property extensions aren't supported");
            }
            (ty_of_tag(&p), size, index)
        };
        if size < 0 {
            bail!("gvas: negative property size");
        }
        let size = size as usize;
        if index != 0 {
            p.insert("index".into(), json!(index));
        }
        let body = r.take(size)?;
        let mut sub = Reader { b: body, i: 0 };
        let mut tagged = p.clone();
        let parsed = read_value(&mut sub, &t, &mut tagged, size, ctx, depth).and_then(|v| {
            if sub.i != size {
                bail!("gvas: property size does not match");
            }
            Ok(v)
        });
        match parsed {
            // a boolean's value is in its tag
            Ok(_) if t.name == "BoolProperty" => {}
            Ok(v) => {
                tagged.insert("value".into(), v);
                p = tagged;
            }
            Err(_) => {
                p.insert("raw".into(), json!(STANDARD.encode(body)));
            }
        }
        let key = if index != 0 { format!("{name}[{index}]") } else { name.clone() };
        if m.contains_key(&key) {
            bail!("gvas: property `{key}` appears twice");
        }
        if key != name {
            p.insert("name".into(), json!(name));
        }
        m.insert(key, Value::Object(p));
    }
}

fn write_props(out: &mut Vec<u8>, m: &Map<String, Value>, ctx: Ctx, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        bail!("gvas: properties nested too deeply");
    }
    for (key, pv) in m {
        let p = pv.as_object().ok_or_else(|| anyhow!("gvas: property `{key}` must be an object"))?;
        let name = p.get("name").and_then(Value::as_str).unwrap_or(key);
        let ty_text = p.get("type").and_then(Value::as_str).ok_or_else(|| anyhow!("gvas: property `{key}` needs a `type`"))?;
        let (t, node) = if ctx.v2 {
            let node = parse_node(ty_text)?;
            (ty_of_node(&node), Some(node))
        } else {
            (ty_of_tag(p), None)
        };
        let mut body = vec![];
        match p.get("raw") {
            Some(raw) => body = STANDARD.decode(raw.as_str().unwrap_or_default()).map_err(|_| anyhow!("gvas: `{key}`.raw is not base64"))?,
            None if t.name == "BoolProperty" => {}
            None => {
                let v = p.get("value").ok_or_else(|| anyhow!("gvas: property `{key}` needs a `value`"))?;
                write_value(&mut body, &t, p, v, ctx, depth).with_context(|| format!("gvas: property `{key}`"))?;
            }
        }
        let index = p.get("index").map(int::<i32>).transpose()?.unwrap_or(0);
        let guid = p.get("guid").and_then(Value::as_str).map(|g| unhex(g, 16)).transpose()?;
        let bool_value = || -> Result<bool> {
            p.get("value").and_then(Value::as_bool).ok_or_else(|| anyhow!("gvas: `{key}` must be true or false"))
        };
        put_name(out, name)?;
        if let Some(node) = node {
            write_node(out, &node)?;
            out.extend_from_slice(&(body.len() as i32).to_le_bytes());
            let mut flags = 0u8;
            if index != 0 {
                flags |= FLAG_INDEX;
            }
            if guid.is_some() {
                flags |= FLAG_GUID;
            }
            if p.contains_key("ext") {
                flags |= FLAG_EXT;
            }
            if p.get("native").and_then(Value::as_bool) == Some(true) {
                flags |= FLAG_NATIVE;
            }
            if p.get("skipped").and_then(Value::as_bool) == Some(true) {
                flags |= FLAG_SKIPPED;
            }
            if t.name == "BoolProperty" && bool_value()? {
                flags |= FLAG_TRUE;
            }
            out.push(flags);
            if index != 0 {
                out.extend_from_slice(&index.to_le_bytes());
            }
            if let Some(g) = &guid {
                out.extend_from_slice(g);
            }
            if p.contains_key("ext") {
                out.push(0);
            }
        } else {
            put_name(out, &t.name)?;
            out.extend_from_slice(&(body.len() as i32).to_le_bytes());
            out.extend_from_slice(&index.to_le_bytes());
            let tag_name = |k: &str| -> Result<&str> {
                p.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("gvas: property `{key}` needs `{k}`"))
            };
            match t.name.as_str() {
                "StructProperty" => {
                    put_name(out, tag_name("struct")?)?;
                    out.extend_from_slice(&p.get("struct_guid").and_then(Value::as_str).map(|g| unhex(g, 16)).transpose()?.unwrap_or(vec![0; 16]));
                }
                "BoolProperty" => out.push(match p.get("bool_byte") {
                    Some(b) => int::<u8>(b)?,
                    None => bool_value()? as u8,
                }),
                "ByteProperty" | "EnumProperty" => put_name(out, tag_name("enum")?)?,
                "ArrayProperty" | "SetProperty" => put_name(out, tag_name("inner")?)?,
                "MapProperty" => {
                    put_name(out, tag_name("key_type")?)?;
                    put_name(out, tag_name("value_type")?)?;
                }
                _ => {}
            }
            match &guid {
                Some(g) => {
                    out.push(1);
                    out.extend_from_slice(g);
                }
                None => out.push(0),
            }
            if ctx.ext {
                out.push(0);
            }
        }
        out.extend_from_slice(&body);
    }
    put_name(out, "None")
}

// ----------------------------------------------------------------- header

pub fn decode(b: &[u8]) -> Result<Value> {
    if b.len() < 8 || &b[..4] != MAGIC {
        bail!("gvas: no GVAS header (compressed or encrypted saves aren't supported)");
    }
    let mut r = Reader { b, i: 4 };
    let mut h = Map::new();
    let sgv = r.i32()?;
    h.insert("save_game_version".into(), json!(sgv));
    h.insert("package_version".into(), json!(r.i32()?));
    let ue5 = if sgv >= 3 {
        let v = r.i32()?;
        h.insert("package_version_ue5".into(), json!(v));
        v
    } else {
        0
    };
    let ctx = Ctx::new(ue5);
    h.insert("engine".into(), json!([r.u16()?, r.u16()?, r.u16()?, r.u32()?]));
    h.insert("branch".into(), r.fstring()?);
    h.insert("custom_format".into(), json!(r.i32()?));
    let n = r.count()?;
    let mut cv = vec![];
    for _ in 0..n {
        let g = r.guid()?;
        cv.push(json!([g, r.i32()?]));
    }
    h.insert("custom_versions".into(), Value::Array(cv));
    h.insert("class".into(), r.fstring()?);
    if ctx.ext {
        let flags = r.u8()?;
        if flags & !0x01 != 0 {
            bail!("gvas: object serialization flags {flags:#x} aren't supported");
        }
        h.insert("object_flags".into(), json!(flags));
    }
    let props = read_props(&mut r, ctx, 0)?;
    let tail = &b[r.i..];
    Ok(json!({ "header": h, "properties": props, "tail": STANDARD.encode(tail) }))
}

pub fn encode(v: &Value) -> Result<Vec<u8>> {
    let h = v.get("header").and_then(Value::as_object).context("gvas: needs a `header`")?;
    let hi = |k: &str| -> Result<i32> { int(h.get(k).ok_or_else(|| anyhow!("gvas: header needs `{k}`"))?) };
    let mut out = MAGIC.to_vec();
    let sgv = hi("save_game_version")?;
    out.extend_from_slice(&sgv.to_le_bytes());
    out.extend_from_slice(&hi("package_version")?.to_le_bytes());
    let ue5 = if sgv >= 3 {
        let v = hi("package_version_ue5")?;
        out.extend_from_slice(&v.to_le_bytes());
        v
    } else {
        0
    };
    let ctx = Ctx::new(ue5);
    let e = h.get("engine").and_then(Value::as_array).filter(|a| a.len() == 4).context("gvas: header needs `engine` [major, minor, patch, changelist]")?;
    for x in &e[..3] {
        out.extend_from_slice(&int::<u16>(x)?.to_le_bytes());
    }
    out.extend_from_slice(&int::<u32>(&e[3])?.to_le_bytes());
    put_fstring(&mut out, h.get("branch").unwrap_or(&Value::Null))?;
    out.extend_from_slice(&hi("custom_format")?.to_le_bytes());
    let cv = h.get("custom_versions").and_then(Value::as_array).context("gvas: header needs `custom_versions`")?;
    out.extend_from_slice(&(cv.len() as i32).to_le_bytes());
    for c in cv {
        let a = c.as_array().filter(|a| a.len() == 2).context("gvas: custom versions are [guid, version]")?;
        out.extend_from_slice(&unhex(a[0].as_str().unwrap_or_default(), 16)?);
        out.extend_from_slice(&int::<i32>(&a[1])?.to_le_bytes());
    }
    put_fstring(&mut out, h.get("class").unwrap_or(&Value::Null))?;
    if ctx.ext {
        out.push(h.get("object_flags").map(int::<u8>).transpose()?.unwrap_or(0));
    }
    write_props(&mut out, v.get("properties").and_then(Value::as_object).context("gvas: needs `properties`")?, ctx, 0)?;
    let tail = STANDARD.decode(v.get("tail").and_then(Value::as_str).unwrap_or_default()).map_err(|_| anyhow!("gvas: `tail` is not base64"))?;
    out.extend_from_slice(&tail);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(ue5: i32) -> Value {
        json!({"save_game_version": 3, "package_version": 522, "package_version_ue5": ue5,
               "engine": [5, 3, 2, 29314046], "branch": "++UE5+Release-5.3", "custom_format": 3,
               "custom_versions": [["22d5549cbe4f26a846072194d082b461", 44]],
               "class": "/Game/Save.Save_C"})
    }

    #[test]
    fn classic_roundtrip() {
        let v = json!({
            "header": header(1009),
            "properties": {
                "Gold": {"type": "IntProperty", "value": 250},
                "Speed": {"type": "FloatProperty", "value": 1.5},
                "Done": {"type": "BoolProperty", "value": true},
                "Name": {"type": "StrProperty", "value": "Žluťoučký"},
                "Plain": {"type": "StrProperty", "value": {"utf16": "abc"}},
                "Empty": {"type": "StrProperty", "value": null},
                "Pos": {"type": "StructProperty", "struct": "Vector", "value": {"x": 1.5, "y": 2.0, "z": 3.0}},
                "Stats": {"type": "StructProperty", "struct": "Stats", "value": {
                    "Level": {"type": "IntProperty", "value": 7}}},
                "Items": {"type": "ArrayProperty", "inner": "StrProperty", "value": ["a", "b"]},
                "Blob": {"type": "ArrayProperty", "inner": "ByteProperty", "value": "AQID"},
                "Slots": {"type": "ArrayProperty", "inner": "StructProperty",
                          "inner_tag": {"name": "Slots", "struct": "Slot"},
                          "value": [{"At": {"type": "StructProperty", "struct": "Vector", "value": {"x": 1.0, "y": 2.0, "z": 3.0}}}]},
                "Scores": {"type": "MapProperty", "key_type": "NameProperty", "value_type": "IntProperty",
                           "value": [["Alice", 3], ["Bob", 5]]},
                "Mode": {"type": "ByteProperty", "enum": "EMode", "value": "EMode::Hard"},
                "Raw": {"type": "ByteProperty", "enum": "None", "value": 4},
                "Arr[2]": {"type": "IntProperty", "index": 2, "name": "Arr", "value": 9}
            },
            "tail": "AAAAAA=="
        });
        let b = encode(&v).unwrap();
        // UE 5 vectors are doubles: 3 * 8 bytes
        assert!(b.windows(8).any(|w| w == 1.5f64.to_le_bytes()));
        let back = decode(&b).unwrap();
        assert_eq!(back, v);
        assert_eq!(encode(&back).unwrap(), b);
    }

    #[test]
    fn complete_type_names_roundtrip() {
        let mut h = header(1012);
        h["object_flags"] = json!(0);
        let v = json!({
            "header": h,
            "properties": {
                "Level": {"type": "NameProperty", "value": "TheSeizureMap"},
                "Deaths": {"type": "IntProperty", "value": 49},
                "Pin": {"type": "ArrayProperty(IntProperty)", "value": [5, 7, 2]},
                "Begun?": {"type": "BoolProperty", "value": true},
                "Off": {"type": "BoolProperty", "value": false},
                "Quality": {"type": "ByteProperty(GraphicsSettings(/Game/Enums/GraphicsSettings))", "value": "GraphicsSettings::NewEnumerator1"},
                "Spot": {"type": "StructProperty(Vector(/Script/CoreUObject))", "value": {"x": 1.0, "y": 2.0, "z": 3.0}},
                "Slots": {"type": "ArrayProperty(StructProperty(Slot(/Game/Slot)))", "value": [
                    {"Id": {"type": "IntProperty", "value": 1}}, {"Id": {"type": "IntProperty", "value": 2}}]},
                "Tags": {"type": "MapProperty(NameProperty,BoolProperty)", "value": [["a", true]]},
                "Many[3]": {"type": "IntProperty", "index": 3, "name": "Many", "value": 1, "guid": "000102030405060708090a0b0c0d0e0f"}
            },
            "tail": "AAAAAA=="
        });
        let b = encode(&v).unwrap();
        let back = decode(&b).unwrap();
        assert_eq!(back, v);
        assert_eq!(encode(&back).unwrap(), b);
        assert!(parse_node("A(B").is_err());
        assert_eq!(node_text(&parse_node("A(B,C(D))").unwrap()), "A(B,C(D))");
    }

    #[test]
    fn unknown_property_is_kept_raw() {
        let mut b = encode(&json!({
            "header": header(1009), "tail": "",
            "properties": {"T": {"type": "IntProperty", "value": 1}}
        }))
        .unwrap();
        // turn the IntProperty into a type the codec doesn't know
        let at = b.windows(11).position(|w| w == b"IntProperty").unwrap();
        b[at..at + 11].copy_from_slice(b"XyzProperty");
        let v = decode(&b).unwrap();
        assert_eq!(v["properties"]["T"]["raw"], "AQAAAA==");
        assert_eq!(encode(&v).unwrap(), b);
        assert!(decode(b"GVA").is_err());
    }
}
