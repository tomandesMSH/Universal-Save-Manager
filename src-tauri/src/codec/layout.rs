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
