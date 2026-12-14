use super::Data;
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde::Serialize;
use serde_json::Value;
use std::io::{Read, Write};

const BOM: &[u8] = b"\xEF\xBB\xBF";

pub fn utf8_decode(b: &[u8]) -> Result<Data> {
    let b = b.strip_prefix(BOM).unwrap_or(b);
    Ok(Data::Text(String::from_utf8(b.to_vec()).context("not valid UTF-8")?))
}

pub fn utf8_encode(t: String, prev: Option<&[u8]>) -> Result<Data> {
    let mut out = Vec::with_capacity(t.len() + 3);
    if prev.is_some_and(|p| p.starts_with(BOM)) {
        out.extend_from_slice(BOM);
    }
    out.extend_from_slice(t.as_bytes());
    Ok(Data::Bytes(out))
}

pub fn latin1_decode(b: &[u8]) -> Result<Data> {
    Ok(Data::Text(b.iter().map(|&x| x as char).collect()))
}

pub fn latin1_encode(t: &str) -> Result<Data> {
    t.chars()
        .map(|c| u8::try_from(c as u32).map_err(|_| anyhow!("{c:?} cannot be written as Latin-1")))
        .collect::<Result<Vec<u8>>>()
        .map(Data::Bytes)
}

const BOM16: &[u8] = b"\xFF\xFE";

pub fn utf16le_decode(b: &[u8]) -> Result<Data> {
    let b = b.strip_prefix(BOM16).unwrap_or(b);
    if b.len() % 2 != 0 {
        bail!("UTF-16 text has an odd number of bytes");
    }
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    Ok(Data::Text(String::from_utf16(&units).context("not valid UTF-16")?))
}

pub fn utf16le_encode(t: &str, prev: Option<&[u8]>) -> Result<Data> {
    let mut out = Vec::with_capacity(t.len() * 2 + 2);
    if prev.is_some_and(|p| p.starts_with(BOM16)) {
        out.extend_from_slice(BOM16);
    }
    for u in t.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(Data::Bytes(out))
}

/// Move every character's code point by `by`.
pub fn char_shift(t: &str, by: i64) -> Result<Data> {
    t.chars()
        .map(|c| {
            u32::try_from(c as i64 + by)
                .ok()
                .and_then(char::from_u32)
                .ok_or_else(|| anyhow!("{c:?} can't be shifted by {by}"))
        })
        .collect::<Result<String>>()
        .map(Data::Text)
}

/// Byte offsets of the exponent marker (`e`/`E`) of every number outside
/// strings.
fn exponent_marks(s: &str) -> Vec<usize> {
    let b = s.as_bytes();
    let mut marks = Vec::new();
    let mut in_str = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'e' | b'E' if !in_str && i > 0 && b[i - 1].is_ascii_digit() => marks.push(i),
            _ => {}
        }
        i += 1;
    }
    marks
}

/// serde_json always writes exponents as `e+38` / `e-7`. Rewrite them in the
/// style the original file used: `E` or `e`, with or without `+` (Unity
/// writes `3.4e38`, .NET `3.4E+38`). Files without exponents are untouched.
fn match_exponent_style(out: String, prev: Option<&str>) -> String {
    let Some(prev) = prev else { return out };
    let pm = exponent_marks(prev);
    let om = exponent_marks(&out);
    if pm.is_empty() || om.is_empty() {
        return out;
    }
    let pb = prev.as_bytes();
    let upper = pm.iter().any(|&i| pb[i] == b'E');
    let plus = pm.iter().any(|&i| pb.get(i + 1) == Some(&b'+'));
    let mut res = out.as_bytes().to_vec();
    // walk backwards so earlier offsets stay valid
    for &i in om.iter().rev() {
        res[i] = if upper { b'E' } else { b'e' };
        let has_plus = res.get(i + 1) == Some(&b'+');
        let positive = !matches!(res.get(i + 1), Some(b'-'));
        if has_plus && !plus {
            res.remove(i + 1);
        } else if !has_plus && plus && positive {
            res.insert(i + 1, b'+');
        }
    }
    String::from_utf8(res).unwrap_or(out)
}

pub fn json_decode(t: &str) -> Result<Data> {
    Ok(Data::Value(serde_json::from_str(t).context("not valid JSON")?))
}

/// Write JSON in the same shape as the file it replaces: compact stays
/// compact, pretty keeps its indent string and trailing newline.
pub fn json_encode(v: &Value, prev: Option<&str>) -> Result<Data> {
    // The second line is the first member at depth 1, so its leading
    // whitespace is the indent, which may be empty (`{\n"a": 1\n}`).
    let indent = prev.filter(|p| p.trim_end().contains('\n')).map(|p| {
        p.lines()
            .nth(1)
            .filter(|l| !matches!(l.trim(), "}" | "]" | "}," | "],"))
            .map(|l| l.chars().take_while(|c| *c == ' ' || *c == '\t').collect::<String>())
            .unwrap_or_else(|| "  ".into())
    });
    // pretty files written on Windows: serde_json only writes `\n`, and
    // strings never hold a raw newline, so every `\n` is a line break
    let crlf = indent.is_some() && prev.is_some_and(|p| p.trim_end().contains("\r\n"));
    let s = match indent {
        Some(ind) => {
            let mut buf = Vec::new();
            let fmt = serde_json::ser::PrettyFormatter::with_indent(ind.as_bytes());
            let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
            v.serialize(&mut ser)?;
            String::from_utf8(buf)?
        }
        None => serde_json::to_string(v)?,
    };
    let mut s = match_exponent_style(s, prev);
    if crlf {
        s = s.replace('\n', "\r\n");
    }
    if let Some(p) = prev {
        let trailing = &p[p.trim_end().len()..];
        s.push_str(trailing);
    }
    Ok(Data::Text(s))
}

pub fn lines_decode(t: &str) -> Result<Data> {
    if t.is_empty() {
        return Ok(Data::Value(Value::Array(vec![])));
    }
    let body = t.strip_suffix("\r\n").or_else(|| t.strip_suffix('\n')).unwrap_or(t);
    let lines = body
        .split('\n')
        .map(|l| Value::String(l.strip_suffix('\r').unwrap_or(l).to_string()))
        .collect();
    Ok(Data::Value(Value::Array(lines)))
}

pub fn lines_encode(v: &Value, prev: Option<&str>) -> Result<Data> {
    let Value::Array(a) = v else { bail!("lines must be a JSON array of strings") };
    let p = prev.unwrap_or("");
    let eol = if p.contains("\r\n") || (p.is_empty() && cfg!(windows)) { "\r\n" } else { "\n" };
    let parts: Vec<String> = a
        .iter()
        .map(|x| match x {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .collect();
    let mut s = parts.join(eol);
    if p.ends_with('\n') {
        s.push_str(eol);
    }
    Ok(Data::Text(s))
}

/// .NET `BinaryWriter.Write(string)`: 7-bit varint byte length, then the body.
pub fn dotnet_decode(raw: &[u8]) -> Result<Data> {
    let mut n: usize = 0;
    for (i, b) in raw.iter().take(5).enumerate() {
        n |= ((b & 0x7F) as usize) << (7 * i);
        if b & 0x80 == 0 {
            let body = &raw[i + 1..];
            if n != body.len() {
                bail!("length prefix says {n} bytes, file body has {}", body.len());
            }
            return Ok(Data::Bytes(body.to_vec()));
        }
    }
    bail!("invalid 7-bit length prefix")
}

pub fn dotnet_encode(body: Vec<u8>) -> Result<Data> {
    let mut out = Vec::with_capacity(body.len() + 5);
    let mut n = body.len();
    while n >= 0x80 {
        out.push((n as u8 & 0x7F) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
    out.extend_from_slice(&body);
    Ok(Data::Bytes(out))
}

pub fn base64_decode(t: &str, url_safe: bool) -> Result<Data> {
    use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let clean: String = t.chars().filter(|c| !c.is_whitespace() && *c != '=').collect();
    let engine = if url_safe { URL_SAFE_NO_PAD } else { STANDARD_NO_PAD };
    Ok(Data::Bytes(engine.decode(clean).context("not valid base64")?))
}

pub fn base64_encode(b: &[u8], url_safe: bool, prev: Option<&str>) -> Result<Data> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    let padded = prev.map_or(true, |p| p.trim_end().ends_with('=') || p.trim_end().len() % 4 == 0);
    let s = match (url_safe, padded) {
        (false, true) => STANDARD.encode(b),
        (false, false) => STANDARD_NO_PAD.encode(b),
        (true, true) => URL_SAFE.encode(b),
        (true, false) => URL_SAFE_NO_PAD.encode(b),
    };
    Ok(Data::Text(s))
}

fn aes_cipher(key: &[u8]) -> Result<Box<dyn Fn(&mut [u8], bool)>> {
    use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
    macro_rules! make {
        ($t:ty) => {{
            let c = <$t>::new_from_slice(key).map_err(|_| anyhow!("bad AES key"))?;
            Box::new(move |block: &mut [u8], enc: bool| {
                let b = GenericArray::from_mut_slice(block);
                if enc { c.encrypt_block(b) } else { c.decrypt_block(b) }
            }) as Box<dyn Fn(&mut [u8], bool)>
        }};
    }
    Ok(match key.len() {
        16 => make!(aes::Aes128),
        24 => make!(aes::Aes192),
        32 => make!(aes::Aes256),
        n => bail!("AES key must be 16, 24 or 32 bytes, got {n}"),
    })
}

pub fn aes_ecb_decrypt(b: &[u8], key: &[u8]) -> Result<Data> {
    if b.is_empty() || b.len() % 16 != 0 {
        bail!("AES data length {} is not a multiple of 16", b.len());
    }
    let f = aes_cipher(key)?;
    let mut out = b.to_vec();
    out.chunks_mut(16).for_each(|c| f(c, false));
    let pad = *out.last().unwrap() as usize;
    if pad == 0 || pad > 16 || !out[out.len() - pad..].iter().all(|&x| x as usize == pad) {
        bail!("wrong AES key or not PKCS#7 padded");
    }
    out.truncate(out.len() - pad);
    Ok(Data::Bytes(out))
}

pub fn aes_ecb_encrypt(b: &[u8], key: &[u8]) -> Result<Data> {
    let f = aes_cipher(key)?;
    let pad = 16 - b.len() % 16;
    let mut out = b.to_vec();
    out.extend(std::iter::repeat(pad as u8).take(pad));
    out.chunks_mut(16).for_each(|c| f(c, true));
    Ok(Data::Bytes(out))
}

pub fn zlib_decode(b: &[u8]) -> Result<Data> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(b).read_to_end(&mut out).context("not zlib data")?;
    Ok(Data::Bytes(out))
}

pub fn zlib_encode(b: &[u8]) -> Result<Data> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(b)?;
    Ok(Data::Bytes(e.finish()?))
}

pub fn gzip_decode(b: &[u8]) -> Result<Data> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(b).read_to_end(&mut out).context("not gzip data")?;
    Ok(Data::Bytes(out))
}

pub fn gzip_encode(b: &[u8]) -> Result<Data> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(b)?;
    Ok(Data::Bytes(e.finish()?))
}

pub fn key_bytes(key: &Option<String>, key_hex: &Option<String>) -> Result<Vec<u8>> {
    let k = match (key, key_hex) {
        (Some(k), None) => k.as_bytes().to_vec(),
        (None, Some(h)) => {
            let h: String = h.chars().filter(|c| c.is_ascii_hexdigit()).collect();
            if h.len() % 2 != 0 {
                bail!("key_hex has an odd number of digits");
            }
            (0..h.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&h[i..i + 2], 16).map_err(|e| anyhow!(e)))
                .collect::<Result<_>>()?
        }
        _ => bail!("needs exactly one of `key` or `key_hex`"),
    };
    if k.is_empty() {
        bail!("key is empty");
    }
    Ok(k)
}

pub fn xor(b: &[u8], key: &[u8], blocks: Option<usize>) -> Result<Data> {
    if key.is_empty() {
        bail!("xor key is empty");
    }
    let Some(n) = blocks else {
        return Ok(Data::Bytes(b.iter().zip(key.iter().cycle()).map(|(x, k)| x ^ k).collect()));
    };
    if n == 0 {
        bail!("xor blocks must be at least 1");
    }
    let mut out = b.to_vec();
    let size = b.len() / n;
    if size > 0 {
        for block in out.chunks_exact_mut(size).take(n) {
            block.iter_mut().zip(key).for_each(|(x, k)| *x ^= k);
        }
    }
    Ok(Data::Bytes(out))
}

pub fn skip_decode(b: &[u8], n: usize, tail: usize) -> Result<Data> {
    if b.len() < n + tail {
        bail!("file is shorter than its {n}-byte header plus {tail}-byte trailer");
    }
    Ok(Data::Bytes(b[n..b.len() - tail].to_vec()))
}

pub fn skip_encode(body: Vec<u8>, n: usize, tail: usize, prev: Option<&[u8]>) -> Result<Data> {
    let (head, trailer) = match prev {
        Some(p) if p.len() >= n + tail => (p[..n].to_vec(), p[p.len() - tail..].to_vec()),
        _ => (vec![0; n], vec![0; tail]),
    };
    let mut out = head;
    out.extend(body);
    out.extend(trailer);
    Ok(Data::Bytes(out))
}

#[cfg(test)]
mod xor_tests {
    use super::*;

    #[test]
    fn blocks_cover_the_start_of_each_block() {
        let plain: Vec<u8> = (0u8..25).collect();
        // 25 bytes in 2 blocks: size 12, tail of 1 byte stays plain
        let Data::Bytes(enc) = xor(&plain, &[0xff, 0xff], Some(2)).unwrap() else { unreachable!() };
        let changed: Vec<usize> = (0..25).filter(|&i| enc[i] != plain[i]).collect();
        assert_eq!(changed, [0, 1, 12, 13]);
        let Data::Bytes(back) = xor(&enc, &[0xff, 0xff], Some(2)).unwrap() else { unreachable!() };
        assert_eq!(back, plain);
        assert!(xor(&plain, &[1], Some(0)).is_err());
    }
}

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn utf16_and_shift() {
        let raw = b"\xFF\xFE{\0\"\0a\0\"\0}\0";
        let Data::Text(t) = utf16le_decode(raw).unwrap() else { panic!() };
        assert_eq!(t, "{\"a\"}");
        let Data::Bytes(back) = utf16le_encode(&t, Some(raw)).unwrap() else { panic!() };
        assert_eq!(back, raw);
        let Data::Bytes(plain) = utf16le_encode("é", None).unwrap() else { panic!() };
        assert_eq!(plain, b"\xE9\0");
        assert!(utf16le_decode(b"a").is_err());
        let Data::Text(s) = char_shift("-rto-", -11).unwrap() else { panic!() };
        assert_eq!(s, "\"gid\"");
        let Data::Text(back) = char_shift(&s, 11).unwrap() else { panic!() };
        assert_eq!(back, "-rto-");
        assert!(char_shift("\0", -1).is_err());
    }
}
