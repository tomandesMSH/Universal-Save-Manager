//! Klei persistent strings (Don't Starve, Don't Starve Together, Oxygen Not
//! Included mods): an 11-byte `KLEI     1D` header, then base64 of a
//! 16-byte header (u32 1, u32 16, uncompressed size, compressed size) and
//! zlib data. A space instead of `D` means the data follows as is.

use super::Data;
use anyhow::{bail, Context, Result};
use base64::Engine;
use std::io::{Read, Write};

const MAGIC: &[u8] = b"KLEI     1";

pub fn decode(b: &[u8]) -> Result<Data> {
    if b.len() < 11 || &b[..10] != MAGIC {
        bail!("not a Klei file (no `KLEI     1` header)");
    }
    match b[10] {
        b' ' => Ok(Data::Bytes(b[11..].to_vec())),
        b'D' => {
            let body: Vec<u8> = b[11..].iter().copied().filter(|c| !c.is_ascii_whitespace()).collect();
            let raw = base64::engine::general_purpose::STANDARD.decode(&body).context("Klei data is not base64")?;
            if raw.len() < 16 {
                bail!("Klei data is too short");
            }
            let word = |i: usize| u32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
            if word(0) != 1 || word(1) != 16 || word(3) != raw.len() - 16 {
                bail!("unexpected Klei header {:?}", (word(0), word(1), word(2), word(3)));
            }
            let mut out = Vec::with_capacity(word(2));
            flate2::read::ZlibDecoder::new(&raw[16..]).read_to_end(&mut out).context("Klei data is not zlib")?;
            if out.len() != word(2) {
                bail!("Klei data has {} bytes, header says {}", out.len(), word(2));
            }
            Ok(Data::Bytes(out))
        }
        c => bail!("unknown Klei flag {:?}", c as char),
    }
}

/// Writes the same flag as `prev` (compressed when there is none). Klei
/// compresses at zlib level 9, so unchanged data comes back byte for byte.
pub fn encode(plain: &[u8], prev: Option<&[u8]>) -> Result<Data> {
    let mut out = MAGIC.to_vec();
    if prev.is_some_and(|p| p.len() > 10 && p[10] == b' ') {
        out.push(b' ');
        out.extend_from_slice(plain);
        return Ok(Data::Bytes(out));
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    z.write_all(plain)?;
    let z = z.finish()?;
    let mut raw = Vec::with_capacity(16 + z.len());
    for w in [1u32, 16, plain.len() as u32, z.len() as u32] {
        raw.extend_from_slice(&w.to_le_bytes());
    }
    raw.extend_from_slice(&z);
    out.push(b'D');
    out.extend_from_slice(base64::engine::general_purpose::STANDARD.encode(raw).as_bytes());
    Ok(Data::Bytes(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(d: Data) -> Vec<u8> {
        match d {
            Data::Bytes(b) => b,
            _ => unreachable!(),
        }
    }

    #[test]
    fn roundtrip_both_flags() {
        let plain = br#"[{"character":"wilson","days_survived":7}]"#;
        let enc = bytes(encode(plain, None).unwrap());
        assert!(enc.starts_with(b"KLEI     1D"));
        assert_eq!(bytes(decode(&enc).unwrap()), plain);
        assert_eq!(bytes(encode(plain, Some(&enc)).unwrap()), enc);
        let raw = b"KLEI     1 done".to_vec();
        assert_eq!(bytes(decode(&raw).unwrap()), b"done");
        assert_eq!(bytes(encode(b"done", Some(&raw)).unwrap()), raw);
        assert!(decode(b"KLEI     1Dnotbase64!").is_err());
        assert!(decode(b"KLEX     1 x").is_err());
    }
}
