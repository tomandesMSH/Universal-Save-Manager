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
// one after another, so a length-prefixed string moves everything after it.
// Bytes after the last field are kept when writing.

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordField {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: RecordType,
    #[serde(default)]
    pub big_endian: bool,
}

#[derive(Debug, Clone, Copy, Deserialize)]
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
            RecordType::StrI32 | RecordType::Str7bit => return None,
        })
    }
}

fn as_struct(f: &RecordField, ty: FieldType, offset: usize) -> StructField {
    StructField { name: f.name.clone(), offset, ty, big_endian: f.big_endian }
}

/// Reads the record; returns the values and where the last field ends.
fn record_read(b: &[u8], fields: &[RecordField]) -> Result<(Map<String, Value>, usize)> {
    let mut m = Map::new();
    let mut i = 0usize;
    for f in fields {
        let v = match f.ty.number() {
            Some(ty) => {
                let Data::Value(Value::Object(mut one)) = decode(b, &[as_struct(f, ty, i)])? else { unreachable!() };
                i += ty.size();
                one.remove(&f.name).unwrap_or(Value::Null)
            }
            None => {
                let (len, start) = match f.ty {
                    RecordType::StrI32 => {
                        let s = b.get(i..i + 4).ok_or_else(|| anyhow!("field `{}` is past the end of the file", f.name))?;
                        let n = rd!(i32, s, f.big_endian);
                        if n < 0 {
                            bail!("field `{}` has a negative length", f.name);
                        }
                        (n as usize, i + 4)
                    }
                    _ => {
                        let (mut n, mut shift, mut j) = (0usize, 0u32, i);
                        loop {
                            let x = *b.get(j).ok_or_else(|| anyhow!("field `{}` is past the end of the file", f.name))?;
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
                        (n, j)
                    }
                };
                let s = b.get(start..start + len).ok_or_else(|| anyhow!("field `{}` runs past the end of the file", f.name))?;
                i = start + len;
                Value::String(match f.ty {
                    RecordType::StrI32 => s.iter().map(|&c| c as char).collect(),
                    _ => std::str::from_utf8(s).map_err(|_| anyhow!("field `{}` is not UTF-8", f.name))?.to_string(),
                })
            }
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
        match f.ty.number() {
            Some(ty) => {
                let one: Map<String, Value> = [(f.name.clone(), val.clone())].into_iter().collect();
                let Data::Bytes(b) = encode(&Value::Object(one), &[as_struct(f, ty, 0)], Some(&vec![0u8; ty.size()]))? else { unreachable!() };
                out.extend_from_slice(&b);
            }
            None => {
                let s = val.as_str().ok_or_else(|| anyhow!("field `{}` must be text", f.name))?;
                match f.ty {
                    RecordType::StrI32 => {
                        let bytes: Vec<u8> = s
                            .chars()
                            .map(|c| u8::try_from(c as u32).map_err(|_| anyhow!("field `{}`: `{c}` can't be stored", f.name)))
                            .collect::<Result<_>>()?;
                        out.extend_from_slice(&wr!(bytes.len() as i32, f.big_endian));
                        out.extend_from_slice(&bytes);
                    }
                    _ => {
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
                }
            }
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
}
