//! Fixed binary layouts: `{ codec = "struct", fields = [...] }`.
//! Decoding reads the named fields into a JSON object. Encoding patches them
//! into the original bytes, so anything the layout doesn't describe survives.

use super::Data;
use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use serde_json::{Map, Number, Value};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructField {
    pub name: String,
    pub offset: usize,
    #[serde(rename = "type")]
    pub ty: FieldType,
    #[serde(default)]
    pub big_endian: bool,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
    Bool,
}

impl FieldType {
    fn size(self) -> usize {
        match self {
            FieldType::U8 | FieldType::I8 | FieldType::Bool => 1,
            FieldType::U16 | FieldType::I16 => 2,
            FieldType::U32 | FieldType::I32 | FieldType::F32 => 4,
            FieldType::U64 | FieldType::I64 | FieldType::F64 => 8,
        }
    }
}

macro_rules! rd {
    ($t:ty, $b:expr, $be:expr) => {{
        let arr: [u8; std::mem::size_of::<$t>()] = $b.try_into().unwrap();
        if $be { <$t>::from_be_bytes(arr) } else { <$t>::from_le_bytes(arr) }
    }};
}
macro_rules! wr {
    ($v:expr, $be:expr) => {{
        let v = $v;
        if $be { v.to_be_bytes().to_vec() } else { v.to_le_bytes().to_vec() }
    }};
}

fn slot<'a>(b: &'a [u8], f: &StructField) -> Result<&'a [u8]> {
    b.get(f.offset..f.offset + f.ty.size())
        .ok_or_else(|| anyhow!("field `{}` at 0x{:X} is past the end of the file", f.name, f.offset))
}

pub fn decode(b: &[u8], fields: &[StructField]) -> Result<Data> {
    let mut m = Map::new();
    for f in fields {
        let s = slot(b, f)?;
        let be = f.big_endian;
        let v = match f.ty {
            FieldType::U8 => Value::from(s[0]),
            FieldType::I8 => Value::from(s[0] as i8),
            FieldType::Bool => Value::Bool(s[0] != 0),
            FieldType::U16 => Value::from(rd!(u16, s, be)),
            FieldType::I16 => Value::from(rd!(i16, s, be)),
            FieldType::U32 => Value::from(rd!(u32, s, be)),
            FieldType::I32 => Value::from(rd!(i32, s, be)),
            FieldType::U64 => Value::from(rd!(u64, s, be)),
            FieldType::I64 => Value::from(rd!(i64, s, be)),
            FieldType::F32 => Number::from_f64(rd!(f32, s, be) as f64).map_or(Value::Null, Value::Number),
            FieldType::F64 => Number::from_f64(rd!(f64, s, be)).map_or(Value::Null, Value::Number),
        };
        m.insert(f.name.clone(), v);
    }
    Ok(Data::Value(Value::Object(m)))
}

pub fn encode(v: &Value, fields: &[StructField], prev: Option<&[u8]>) -> Result<Data> {
    let Some(prev) = prev else {
        bail!("struct layouts can only patch an existing file");
    };
    let mut out = prev.to_vec();
    for f in fields {
        slot(&out, f)?;
        let val = v.get(&f.name).ok_or_else(|| anyhow!("field `{}` is missing", f.name))?;
        let be = f.big_endian;
        let int = || {
            val.as_i64()
                .map(|n| n as i128)
                .or_else(|| val.as_u64().map(|n| n as i128))
                .ok_or_else(|| anyhow!("field `{}` must be an integer", f.name))
        };
        let fit = |n: i128, lo: i128, hi: i128| -> Result<i128> {
            if n < lo || n > hi {
                bail!("field `{}`: {n} does not fit {:?}", f.name, f.ty);
            }
            Ok(n)
        };
        let bytes = match f.ty {
            FieldType::U8 => vec![fit(int()?, 0, u8::MAX as i128)? as u8],
            FieldType::I8 => vec![fit(int()?, i8::MIN as i128, i8::MAX as i128)? as i8 as u8],
            FieldType::Bool => vec![val.as_bool().ok_or_else(|| anyhow!("field `{}` must be true/false", f.name))? as u8],
            FieldType::U16 => wr!(fit(int()?, 0, u16::MAX as i128)? as u16, be),
            FieldType::I16 => wr!(fit(int()?, i16::MIN as i128, i16::MAX as i128)? as i16, be),
            FieldType::U32 => wr!(fit(int()?, 0, u32::MAX as i128)? as u32, be),
            FieldType::I32 => wr!(fit(int()?, i32::MIN as i128, i32::MAX as i128)? as i32, be),
            FieldType::U64 => wr!(fit(int()?, 0, u64::MAX as i128)? as u64, be),
            FieldType::I64 => wr!(fit(int()?, i64::MIN as i128, i64::MAX as i128)? as i64, be),
            FieldType::F32 | FieldType::F64 => {
                let x = val.as_f64().ok_or_else(|| anyhow!("field `{}` must be a number", f.name))?;
                if matches!(f.ty, FieldType::F32) { wr!(x as f32, be) } else { wr!(x, be) }
            }
        };
        out[f.offset..f.offset + bytes.len()].copy_from_slice(&bytes);
    }
    Ok(Data::Bytes(out))
}

// ---------------------------------------------------------------------------
// Sequential records: `{ codec = "record", fields = [...] }`. Fields are read
// one after another, so a length-prefixed value moves everything after it.
// Bytes after the last field are kept when writing.

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordField {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: RecordType,
    #[serde(default)]
    pub big_endian: bool,
    /// Read this many values in a row into a JSON array.
    #[serde(default)]
    pub count: Option<usize>,
    /// Whole numbers stored with this added (wrapping at the type's size):
    /// the JSON shows the stored number minus `bias`.
    #[serde(default)]
    pub bias: Option<i64>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RecordType {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
    Bool,
    /// i32 character count, then one byte per character (Latin-1).
    StrI32,
    /// .NET BinaryWriter string: 7-bit encoded byte count, then UTF-8.
    Str7bit,
    /// u32 byte count, then a two's complement little-endian integer
    /// (.NET `BigInteger.ToByteArray`), of any size. Shown as its decimal
    /// digits in a string; a JSON number is accepted when writing.
    Bigint,
}

impl RecordType {
    fn number(self) -> Option<FieldType> {
        Some(match self {
            RecordType::U8 => FieldType::U8,
            RecordType::I8 => FieldType::I8,
            RecordType::U16 => FieldType::U16,
            RecordType::I16 => FieldType::I16,
            RecordType::U32 => FieldType::U32,
            RecordType::I32 => FieldType::I32,
            RecordType::U64 => FieldType::U64,
            RecordType::I64 => FieldType::I64,
            RecordType::F32 => FieldType::F32,
            RecordType::F64 => FieldType::F64,
            RecordType::Bool => FieldType::Bool,
            RecordType::StrI32 | RecordType::Str7bit | RecordType::Bigint => return None,
        })
    }
}

fn as_struct(f: &RecordField, ty: FieldType, offset: usize) -> StructField {
    StructField { name: f.name.clone(), offset, ty, big_endian: f.big_endian }
}

/// Bits and signedness of a whole-number type.
fn int_shape(ty: FieldType) -> Option<(u32, bool)> {
    Some(match ty {
        FieldType::U8 => (8, false),
        FieldType::I8 => (8, true),
        FieldType::U16 => (16, false),
        FieldType::I16 => (16, true),
        FieldType::U32 => (32, false),
        FieldType::I32 => (32, true),
        FieldType::U64 => (64, false),
        FieldType::I64 => (64, true),
        _ => return None,
    })
}

/// `x` wrapped into the range of a `bits`-wide integer.
fn wrap_int(x: i128, bits: u32, signed: bool) -> i128 {
    let m = 1i128 << bits;
    let r = x.rem_euclid(m);
    if signed && r >= m / 2 {
        r - m
    } else {
        r
    }
}

fn json_int(x: i128) -> Value {
    match i64::try_from(x) {
        Ok(n) => Value::from(n),
        Err(_) => Value::from(x as u64),
    }
}

fn value_int(v: &Value, name: &str) -> Result<i128> {
    v.as_i64().map(i128::from).or_else(|| v.as_u64().map(i128::from)).ok_or_else(|| anyhow!("field `{name}` must be a whole number"))
}

// .NET BigInteger bytes <-> decimal text, on 32-bit limbs.

fn bigint_minimal(v: &[u8]) -> Vec<u8> {
    let mut v = v.to_vec();
    if v.is_empty() {
        return vec![0];
    }
    while v.len() > 1 {
        let (last, prev) = (v[v.len() - 1], v[v.len() - 2]);
        if (last == 0 && prev & 0x80 == 0) || (last == 0xff && prev & 0x80 != 0) {
            v.pop();
        } else {
            break;
        }
    }
    v
}

fn bigint_to_text(b: &[u8]) -> String {
    let neg = b.last().is_some_and(|x| x & 0x80 != 0);
    // magnitude, little endian
    let mut mag: Vec<u8> = b.to_vec();
    if neg {
        let mut carry = 1u16;
        for x in mag.iter_mut() {
            let y = (!*x) as u16 + carry;
            *x = y as u8;
            carry = y >> 8;
        }
    }
    let mut limbs: Vec<u32> = mag.chunks(4).map(|c| c.iter().rev().fold(0u32, |a, &x| (a << 8) | x as u32)).collect();
    let mut digits = vec![];
    while limbs.iter().any(|&l| l != 0) {
        let mut rem = 0u64;
        for l in limbs.iter_mut().rev() {
            let cur = (rem << 32) | *l as u64;
            *l = (cur / 1_000_000_000) as u32;
            rem = cur % 1_000_000_000;
        }
        digits.push(rem as u32);
    }
    let mut s = match digits.pop() {
        None => "0".to_string(),
        Some(top) => top.to_string(),
    };
    for d in digits.iter().rev() {
        s.push_str(&format!("{d:09}"));
    }
    if neg && s != "0" {
        s.insert(0, '-');
    }
    s
}

fn bigint_from_text(t: &str, name: &str) -> Result<Vec<u8>> {
    let (neg, digits) = match t.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, t),
    };
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        bail!("field `{name}` must be a whole number");
    }
    let mut limbs: Vec<u32> = vec![0];
    for c in digits.bytes() {
        let mut carry = (c - b'0') as u64;
        for l in limbs.iter_mut() {
            let cur = *l as u64 * 10 + carry;
            *l = cur as u32;
            carry = cur >> 32;
        }
        if carry > 0 {
            limbs.push(carry as u32);
        }
    }
    let mut b: Vec<u8> = limbs.iter().flat_map(|l| l.to_le_bytes()).collect();
    b.push(0);
    if neg {
        let mut carry = 1u16;
        for x in b.iter_mut() {
            let y = (!*x) as u16 + carry;
            *x = y as u8;
            carry = y >> 8;
        }
    }
    Ok(bigint_minimal(&b))
}

fn bigint_value(b: &[u8]) -> Value {
    Value::String(bigint_to_text(b))
}

/// Reads one value of field `f` at `i`, moving `i` past it.
fn read_one(b: &[u8], i: &mut usize, f: &RecordField) -> Result<Value> {
    let past = || anyhow!("field `{}` runs past the end of the file", f.name);
    if let Some(ty) = f.ty.number() {
        let Data::Value(Value::Object(mut one)) = decode(b, &[as_struct(f, ty, *i)])? else { unreachable!() };
        *i += ty.size();
        let v = one.remove(&f.name).unwrap_or(Value::Null);
        return Ok(match (f.bias, int_shape(ty)) {
            (Some(bias), Some((bits, signed))) => json_int(wrap_int(value_int(&v, &f.name)? - bias as i128, bits, signed)),
            _ => v,
        });
    }
    match f.ty {
        RecordType::Bigint => {
            let s = b.get(*i..*i + 4).ok_or_else(past)?;
            let n = rd!(u32, s, f.big_endian) as usize;
            let body = b.get(*i + 4..(*i + 4).checked_add(n).ok_or_else(past)?).ok_or_else(past)?;
            *i += 4 + n;
            if bigint_minimal(body) != body {
                bail!("field `{}` is not stored the way .NET writes it", f.name);
            }
            Ok(bigint_value(body))
        }
        RecordType::StrI32 => {
            let s = b.get(*i..*i + 4).ok_or_else(past)?;
            let n = rd!(i32, s, f.big_endian);
            if n < 0 {
                bail!("field `{}` has a negative length", f.name);
            }
            let s = b.get(*i + 4..*i + 4 + n as usize).ok_or_else(past)?;
            *i += 4 + n as usize;
            Ok(Value::String(s.iter().map(|&c| c as char).collect()))
        }
        _ => {
            let (mut n, mut shift, mut j) = (0usize, 0u32, *i);
            loop {
                let x = *b.get(j).ok_or_else(past)?;
                j += 1;
                if shift > 28 {
                    bail!("field `{}` has a bad length", f.name);
                }
                n |= ((x & 0x7f) as usize) << shift;
                shift += 7;
                if x & 0x80 == 0 {
                    break;
                }
            }
            let s = b.get(j..j + n).ok_or_else(past)?;
            *i = j + n;
            Ok(Value::String(std::str::from_utf8(s).map_err(|_| anyhow!("field `{}` is not UTF-8", f.name))?.to_string()))
        }
    }
}

fn write_one(out: &mut Vec<u8>, f: &RecordField, val: &Value) -> Result<()> {
    if let Some(ty) = f.ty.number() {
        let val = match (f.bias, int_shape(ty)) {
            (Some(bias), Some((bits, signed))) => json_int(wrap_int(value_int(val, &f.name)? + bias as i128, bits, signed)),
            _ => val.clone(),
        };
        let one: Map<String, Value> = [(f.name.clone(), val)].into_iter().collect();
        let Data::Bytes(b) = encode(&Value::Object(one), &[as_struct(f, ty, 0)], Some(&vec![0u8; ty.size()]))? else { unreachable!() };
        out.extend_from_slice(&b);
        return Ok(());
    }
    if f.ty == RecordType::Bigint {
        let bytes = match val {
            Value::Number(_) => bigint_from_text(&val.to_string(), &f.name)?,
            Value::String(s) => bigint_from_text(s.trim(), &f.name)?,
            _ => bail!("field `{}` must be a whole number", f.name),
        };
        out.extend_from_slice(&wr!(bytes.len() as u32, f.big_endian));
        out.extend_from_slice(&bytes);
        return Ok(());
    }
    let s = val.as_str().ok_or_else(|| anyhow!("field `{}` must be text", f.name))?;
    if f.ty == RecordType::StrI32 {
        let bytes: Vec<u8> = s
            .chars()
            .map(|c| u8::try_from(c as u32).map_err(|_| anyhow!("field `{}`: `{c}` can't be stored", f.name)))
            .collect::<Result<_>>()?;
        out.extend_from_slice(&wr!(bytes.len() as i32, f.big_endian));
        out.extend_from_slice(&bytes);
    } else {
        let mut n = s.len();
        loop {
            let x = (n & 0x7f) as u8;
            n >>= 7;
            out.push(if n > 0 { x | 0x80 } else { x });
            if n == 0 {
                break;
            }
        }
        out.extend_from_slice(s.as_bytes());
    }
    Ok(())
}

/// Reads the record; returns the values and where the last field ends.
fn record_read(b: &[u8], fields: &[RecordField]) -> Result<(Map<String, Value>, usize)> {
    let mut m = Map::new();
    let mut i = 0usize;
    for f in fields {
        if f.bias.is_some() && f.ty.number().and_then(int_shape).is_none() {
            bail!("field `{}`: bias only works on whole-number types", f.name);
        }
        let v = match f.count {
            Some(n) => Value::Array((0..n).map(|_| read_one(b, &mut i, f)).collect::<Result<_>>()?),
            None => read_one(b, &mut i, f)?,
        };
        if m.insert(f.name.clone(), v).is_some() {
            bail!("record field `{}` is listed twice", f.name);
        }
    }
    Ok((m, i))
}

pub fn record_decode(b: &[u8], fields: &[RecordField]) -> Result<Data> {
    Ok(Data::Value(Value::Object(record_read(b, fields)?.0)))
}

pub fn record_encode(v: &Value, fields: &[RecordField], prev: Option<&[u8]>) -> Result<Data> {
    let mut out = vec![];
    for f in fields {
        let val = v.get(&f.name).ok_or_else(|| anyhow!("field `{}` is missing", f.name))?;
        match f.count {
            Some(n) => {
                let items = val.as_array().filter(|a| a.len() == n).ok_or_else(|| anyhow!("field `{}` must be a list of {n} values", f.name))?;
                for it in items {
                    write_one(&mut out, f, it)?;
                }
            }
            None => write_one(&mut out, f, val)?,
        }
    }
    if let Some(prev) = prev {
        let (_, end) = record_read(prev, fields)?;
        out.extend_from_slice(&prev[end..]);
    }
    Ok(Data::Bytes(out))
}

#[cfg(test)]
mod record_tests {
    use super::*;
    use serde_json::json;

    fn fields() -> Vec<RecordField> {
        serde_json::from_value(json!([
            {"name": "level", "type": "str_i32"},
            {"name": "door", "type": "i32"},
            {"name": "x", "type": "f32"},
            {"name": "name", "type": "str7bit"},
            {"name": "done", "type": "bool"}
        ]))
        .unwrap()
    }

    #[test]
    fn record_roundtrip_keeps_tail() {
        let mut b = vec![];
        b.extend_from_slice(&5i32.to_le_bytes());
        b.extend_from_slice(b"Caves");
        b.extend_from_slice(&(-1i32).to_le_bytes());
        b.extend_from_slice(&1.5f32.to_le_bytes());
        b.push(3);
        b.extend_from_slice(b"Hue");
        b.push(1);
        b.extend_from_slice(b"tail");
        let Data::Value(v) = record_decode(&b, &fields()).unwrap() else { panic!() };
        assert_eq!(v, json!({"level": "Caves", "door": -1, "x": 1.5, "name": "Hue", "done": true}));
        let Data::Bytes(back) = record_encode(&v, &fields(), Some(&b)).unwrap() else { panic!() };
        assert_eq!(back, b);
        let mut e = v.clone();
        e["level"] = json!("Temple");
        e["name"] = json!("é".repeat(70));
        let Data::Bytes(out) = record_encode(&e, &fields(), Some(&b)).unwrap() else { panic!() };
        let Data::Value(again) = record_decode(&out, &fields()).unwrap() else { panic!() };
        assert_eq!(again["level"], "Temple");
        assert_eq!(again["name"], json!("é".repeat(70)));
        assert!(out.ends_with(b"tail"));
        e["level"] = json!("日本");
        assert!(record_encode(&e, &fields(), Some(&b)).is_err());
        assert!(record_decode(&b[..6], &fields()).is_err());
    }

    #[test]
    fn arrays_bias_and_bigints() {
        let fields: Vec<RecordField> = serde_json::from_value(json!([
            {"name": "ver", "type": "u32"},
            {"name": "cash", "type": "bigint", "count": 3},
            {"name": "lv", "type": "i64", "bias": 65536, "count": 2},
            {"name": "n", "type": "i32", "bias": 65536}
        ]))
        .unwrap();
        let mut b = 7u32.to_le_bytes().to_vec();
        for x in [vec![0u8], vec![0x80, 0x00], vec![0x01; 12]] {
            b.extend_from_slice(&(x.len() as u32).to_le_bytes());
            b.extend_from_slice(&x);
        }
        b.extend_from_slice(&(65536u64 + 5).to_le_bytes());
        b.extend_from_slice(&(65536u64 - 1).to_le_bytes());
        b.extend_from_slice(&65535u32.to_le_bytes());
        let Data::Value(v) = record_decode(&b, &fields).unwrap() else { panic!() };
        assert_eq!(v["cash"], json!(["0", "128", "310698676526526814092329217"]));
        assert_eq!(v["lv"], json!([5, -1]));
        assert_eq!(v["n"], json!(-1));
        let Data::Bytes(back) = record_encode(&v, &fields, Some(&b)).unwrap() else { panic!() };
        assert_eq!(back, b);
        let mut e = v.clone();
        e["cash"] = json!(["-129", "99999999999999999999999999999", 1]);
        let Data::Bytes(out) = record_encode(&e, &fields, Some(&b)).unwrap() else { panic!() };
        let Data::Value(again) = record_decode(&out, &fields).unwrap() else { panic!() };
        assert_eq!(again["cash"], json!(["-129", "99999999999999999999999999999", "1"]));
        assert_eq!(bigint_from_text("-129", "x").unwrap(), vec![0x7f, 0xff]);
        assert_eq!(bigint_from_text("255", "x").unwrap(), vec![0xff, 0x00]);
    }
}
