//! Encrypted containers that engines write for their saves.
//!
//! * `godot_encrypted`: Godot's `FileAccessEncrypted` ("GDEC"), written by
//!   `FileAccess.open_encrypted_with_pass` and `ConfigFile.save_encrypted_pass`.
//!   Godot 4 uses AES-256-CFB with a random IV stored in the file, Godot 3
//!   AES-256-ECB. Both store an MD5 of the plain data, which decoding checks.
//! * `es3`: Easy Save 3 (Unity) AES encryption: a 16-byte IV, then
//!   AES-128-CBC with PKCS#7, the key derived with PBKDF2-HMAC-SHA1 (100
//!   rounds) from the password, salted with the IV.
//!
//! Encoding reuses the IV of the file being replaced, so an unchanged save
//! comes back byte for byte.

use super::Data;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use anyhow::{anyhow, bail, Context, Result};
use md5::{Digest, Md5};

const GDEC: &[u8; 4] = b"GDEC";

/// The key Godot derives from a password: the MD5 hex digest as ASCII.
pub fn godot_key(password: &str) -> [u8; 32] {
    let hex = format!("{:x}", Md5::digest(password.as_bytes()));
    let mut k = [0u8; 32];
    k.copy_from_slice(hex.as_bytes());
    k
}

fn aes256(key: &[u8]) -> Result<aes::Aes256> {
    aes::Aes256::new_from_slice(key).map_err(|_| anyhow!("Godot keys are 32 bytes, got {}", key.len()))
}

/// CFB-128 as mbedtls does it (Godot 4).
fn cfb(c: &aes::Aes256, iv: &[u8; 16], data: &mut [u8], encrypt: bool) {
    let mut reg = *iv;
    for chunk in data.chunks_mut(16) {
        let mut ks = GenericArray::from(reg);
        c.encrypt_block(&mut ks);
        for (i, b) in chunk.iter_mut().enumerate() {
            let x = *b ^ ks[i];
            reg[i] = if encrypt { x } else { *b };
            *b = x;
        }
    }
}

fn padded(n: usize) -> usize {
    n.div_ceil(16) * 16
}

pub fn godot_decrypt(b: &[u8], key: &[u8], version: u8) -> Result<Data> {
    if b.len() < 28 || &b[..4] != GDEC {
        bail!("not a Godot encrypted file (no GDEC header)");
    }
    let md5 = &b[4..20];
    let length = u64::from_le_bytes(b[20..28].try_into().unwrap()) as usize;
    let c = aes256(key)?;
    let mut out = match version {
        4 => {
            if b.len() < 44 {
                bail!("Godot encrypted file is truncated");
            }
            let iv: [u8; 16] = b[28..44].try_into().unwrap();
            let mut d = b[44..].to_vec();
            if d.len() < length {
                bail!("Godot encrypted file is truncated");
            }
            cfb(&c, &iv, &mut d, false);
            d
        }
        3 => {
            let n = padded(length);
            if b.len() < 28 + n {
                bail!("Godot encrypted file is truncated");
            }
            let mut d = b[28..28 + n].to_vec();
            for blk in d.chunks_mut(16) {
                c.decrypt_block(GenericArray::from_mut_slice(blk));
            }
            d
        }
        v => bail!("godot_encrypted version must be 3 or 4, got {v}"),
    };
    out.truncate(length);
    if Md5::digest(&out).as_slice() != md5 {
        bail!("wrong password or key (MD5 check failed)");
    }
    Ok(Data::Bytes(out))
}

pub fn godot_encrypt(plain: &[u8], key: &[u8], version: u8, prev: Option<&[u8]>) -> Result<Data> {
    let c = aes256(key)?;
    let mut d = plain.to_vec();
    d.resize(padded(plain.len()), 0);
    let mut out = Vec::with_capacity(44 + d.len());
    out.extend_from_slice(GDEC);
    out.extend_from_slice(&Md5::digest(plain));
    out.extend_from_slice(&(plain.len() as u64).to_le_bytes());
    match version {
        4 => {
            let iv: [u8; 16] = match prev {
                Some(p) if p.len() >= 44 && &p[..4] == GDEC => p[28..44].try_into().unwrap(),
                _ => random_iv(),
            };
            out.extend_from_slice(&iv);
            cfb(&c, &iv, &mut d, true);
        }
        3 => {
            for blk in d.chunks_mut(16) {
                c.encrypt_block(GenericArray::from_mut_slice(blk));
            }
        }
        v => bail!("godot_encrypted version must be 3 or 4, got {v}"),
    }
    out.extend_from_slice(&d);
    Ok(Data::Bytes(out))
}

/// Not secret, only needs to differ between files.
fn random_iv() -> [u8; 16] {
    use sha2::{Digest as _, Sha256};
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let h = Sha256::digest(format!("{t}:{}", std::process::id()).as_bytes());
    h[..16].try_into().unwrap()
}

fn es3_key(password: &str, salt: &[u8]) -> [u8; 16] {
    let mut k = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password.as_bytes(), salt, 100, &mut k);
    k
}

macro_rules! with_aes {
    ($key:expr, $c:ident => $body:expr) => {
        match $key.len() {
            16 => {
                let $c = aes::Aes128::new_from_slice($key).unwrap();
                $body
            }
            24 => {
                let $c = aes::Aes192::new_from_slice($key).unwrap();
                $body
            }
            32 => {
                let $c = aes::Aes256::new_from_slice($key).unwrap();
                $body
            }
            n => bail!("AES key must be 16, 24 or 32 bytes, got {n}"),
        }
    };
}

/// AES-CBC with PKCS#7 over `data`.
fn cbc_decrypt(key: &[u8], iv: &[u8; 16], data: &[u8], what: &str) -> Result<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        bail!("{what}: encrypted length {} is not a multiple of 16", data.len());
    }
    let mut out = data.to_vec();
    with_aes!(key, c => {
        let mut chain = *iv;
        for blk in out.chunks_mut(16) {
            let ct: [u8; 16] = (&*blk).try_into().unwrap();
            c.decrypt_block(GenericArray::from_mut_slice(blk));
            blk.iter_mut().zip(chain).for_each(|(x, k)| *x ^= k);
            chain = ct;
        }
    });
    let pad = *out.last().unwrap() as usize;
    if pad == 0 || pad > 16 || !out[out.len() - pad..].iter().all(|&x| x as usize == pad) {
        bail!("{what}: wrong password or key");
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

fn cbc_encrypt(key: &[u8], iv: &[u8; 16], plain: &[u8]) -> Result<Vec<u8>> {
    let pad = 16 - plain.len() % 16;
    let mut d = plain.to_vec();
    d.extend(std::iter::repeat(pad as u8).take(pad));
    with_aes!(key, c => {
        let mut chain = *iv;
        for blk in d.chunks_mut(16) {
            blk.iter_mut().zip(chain).for_each(|(x, k)| *x ^= k);
            c.encrypt_block(GenericArray::from_mut_slice(blk));
            chain = (&*blk).try_into().unwrap();
        }
    });
    Ok(d)
}

fn prev_iv(prev: Option<&[u8]>) -> [u8; 16] {
    match prev {
        Some(p) if p.len() >= 16 => p[..16].try_into().unwrap(),
        _ => random_iv(),
    }
}

/// 16-byte IV in front of the data, then AES-CBC.
fn iv_prefixed_decrypt(b: &[u8], key: &[u8], what: &str) -> Result<Data> {
    if b.len() < 32 {
        bail!("{what}: data is too short ({} bytes)", b.len());
    }
    let iv: [u8; 16] = b[..16].try_into().unwrap();
    Ok(Data::Bytes(cbc_decrypt(key, &iv, &b[16..], what)?))
}

fn iv_prefixed_encrypt(plain: &[u8], key: &[u8], iv: [u8; 16]) -> Result<Data> {
    let mut out = iv.to_vec();
    out.extend(cbc_encrypt(key, &iv, plain)?);
    Ok(Data::Bytes(out))
}

/// AES-CBC with a fixed IV, or with the IV in the first 16 bytes when `iv`
/// is `None` (the previous file's IV is reused on encode).
pub fn aes_cbc_decrypt(b: &[u8], key: &[u8], iv: Option<[u8; 16]>) -> Result<Data> {
    match iv {
        Some(iv) => Ok(Data::Bytes(cbc_decrypt(key, &iv, b, "aes_cbc")?)),
        None => iv_prefixed_decrypt(b, key, "aes_cbc"),
    }
}

pub fn aes_cbc_encrypt(plain: &[u8], key: &[u8], iv: Option<[u8; 16]>, prev: Option<&[u8]>) -> Result<Data> {
    match iv {
        Some(iv) => Ok(Data::Bytes(cbc_encrypt(key, &iv, plain)?)),
        None => iv_prefixed_encrypt(plain, key, prev_iv(prev)),
    }
}

pub fn es3_decrypt(b: &[u8], password: &str) -> Result<Data> {
    if b.len() < 16 {
        bail!("not Easy Save 3 encrypted data (length {})", b.len());
    }
    iv_prefixed_decrypt(b, &es3_key(password, &b[..16]), "Easy Save 3")
}

pub fn es3_encrypt(plain: &[u8], password: &str, prev: Option<&[u8]>) -> Result<Data> {
    // the IV is also the key's salt
    let iv = prev_iv(prev);
    iv_prefixed_encrypt(plain, &es3_key(password, &iv), iv)
}

/// .NET `PasswordDeriveBytes(password, salt, "SHA1", iterations).GetBytes(n)`:
/// Microsoft's PBKDF1, which goes past one hash with a counter prefix.
pub fn password_derive_bytes(password: &[u8], salt: &[u8], iterations: u32, n: usize) -> Vec<u8> {
    use sha1::{Digest as _, Sha1};
    let mut base = Sha1::new().chain_update(password).chain_update(salt).finalize().to_vec();
    for _ in 1..iterations.saturating_sub(1) {
        base = Sha1::digest(&base).to_vec();
    }
    let mut out = Vec::with_capacity(n + 20);
    let mut prefix = 0u32;
    while out.len() < n {
        let mut h = Sha1::new();
        if prefix > 0 {
            h.update(prefix.to_string().as_bytes());
        }
        h.update(&base);
        out.extend_from_slice(&h.finalize());
        prefix += 1;
    }
    out.truncate(n);
    out
}

pub fn dotnet_aes_key(password: &str, salt: &str, iterations: u32, key_bits: usize) -> Result<Vec<u8>> {
    if !matches!(key_bits, 128 | 192 | 256) {
        bail!("dotnet_aes key_size must be 128, 192 or 256");
    }
    Ok(password_derive_bytes(password.as_bytes(), salt.as_bytes(), iterations, key_bits / 8))
}

pub fn dotnet_aes_decrypt(b: &[u8], key: &[u8]) -> Result<Data> {
    iv_prefixed_decrypt(b, key, "dotnet_aes")
}

pub fn dotnet_aes_encrypt(plain: &[u8], key: &[u8], prev: Option<&[u8]>) -> Result<Data> {
    iv_prefixed_encrypt(plain, key, prev_iv(prev))
}

/// A reflected CRC-32 with a 4-byte little-endian trailer. The table comes
/// from `poly` (`no_shift` builds it the way Overcooked does: odd entries are
/// XORed with the polynomial without a shift), or is given whole. The first
/// `skip` bytes are not covered by the checksum.
pub struct Crc {
    table: [u32; 256],
    init: u32,
    xor_out: u32,
    skip: usize,
}

impl Crc {
    pub fn new(poly: u32, init: u32, xor_out: u32, no_shift: bool, table: Option<&[u32]>, skip: usize) -> Result<Self> {
        let table = match table {
            Some(t) => t.try_into().map_err(|_| anyhow!("crc32: table must have 256 entries, got {}", t.len()))?,
            None => {
                let mut t = [0u32; 256];
                for (n, e) in t.iter_mut().enumerate() {
                    let mut c = n as u32;
                    for _ in 0..8 {
                        c = match (c & 1 == 1, no_shift) {
                            (true, true) => c ^ poly,
                            (true, false) => (c >> 1) ^ poly,
                            (false, _) => c >> 1,
                        };
                    }
                    *e = c;
                }
                t
            }
        };
        Ok(Crc { table, init, xor_out, skip })
    }

    pub fn sum(&self, data: &[u8]) -> u32 {
        let mut c = self.init;
        for &x in data.get(self.skip..).unwrap_or(&[]) {
            c = (c >> 8) ^ self.table[((x as u32 ^ c) & 0xff) as usize];
        }
        c ^ self.xor_out
    }

    pub fn strip(&self, b: &[u8]) -> Result<Data> {
        if b.len() < 4 + self.skip {
            bail!("crc32: file is shorter than its checksum");
        }
        let (body, tail) = b.split_at(b.len() - 4);
        if self.sum(body) != u32::from_le_bytes(tail.try_into().unwrap()) {
            bail!("crc32: checksum does not match (wrong parameters or a damaged file)");
        }
        Ok(Data::Bytes(body.to_vec()))
    }

    pub fn append(&self, b: &[u8]) -> Data {
        let mut out = b.to_vec();
        out.extend_from_slice(&self.sum(b).to_le_bytes());
        Data::Bytes(out)
    }
}

#[cfg(test)]
fn crc32(data: &[u8], poly: u32, init: u32, xor_out: u32, no_shift: bool) -> u32 {
    Crc::new(poly, init, xor_out, no_shift, None, 0).unwrap().sum(data)
}

fn hex_digest(algo: &str, data: &[u8], upper: bool) -> Result<String> {
    use sha2::Digest as _;
    let h: Vec<u8> = match algo {
        "md5" => Md5::digest(data).to_vec(),
        "sha1" => sha1::Sha1::digest(data).to_vec(),
        "sha256" => sha2::Sha256::digest(data).to_vec(),
        other => bail!("hash_prefix: unknown hash `{other}` (md5, sha1, sha256)"),
    };
    let s: String = h.iter().map(|b| format!("{b:02x}")).collect();
    Ok(if upper { s.to_uppercase() } else { s })
}

/// The bytes a .NET `Encoding.ASCII.GetBytes` would hash: non-ASCII
/// characters become `?`.
fn hash_input(body: &str, ascii: bool) -> Vec<u8> {
    if ascii {
        body.chars().map(|c| if c.is_ascii() { c as u8 } else { b'?' }).collect()
    } else {
        body.as_bytes().to_vec()
    }
}

/// `HASH...<separator>body`: checks that the header starts with the hex
/// hash of the body and returns the body.
pub fn hash_prefix_decode(t: &str, algo: &str, separator: &str, upper: bool, ascii: bool) -> Result<Data> {
    let (head, body) = t.split_once(separator).with_context(|| format!("hash_prefix: no `{separator}` after the header"))?;
    let want = hex_digest(algo, &hash_input(body, ascii), upper)?;
    if !head.starts_with(&want) {
        bail!("hash_prefix: the header does not start with the {algo} of the data");
    }
    Ok(Data::Text(body.to_string()))
}

pub fn hash_prefix_encode(body: &str, algo: &str, separator: &str, upper: bool, ascii: bool, prev: Option<&str>) -> Result<Data> {
    let digest = hex_digest(algo, &hash_input(body, ascii), upper)?;
    let rest = match prev.and_then(|p| p.split_once(separator)) {
        Some((head, _)) if head.len() >= digest.len() => head[digest.len()..].to_string(),
        _ => String::new(),
    };
    Ok(Data::Text(format!("{digest}{rest}{separator}{body}")))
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
    fn aes_cbc_fixed_and_prefixed_iv() {
        // NIST SP 800-38A F.2.1, first block
        let key: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&"2b7e151628aed2a6abf7158809cf4f3c"[i * 2..i * 2 + 2], 16).unwrap()).collect();
        let iv: [u8; 16] = std::array::from_fn(|i| i as u8);
        let plain = [0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a];
        let enc = bytes(aes_cbc_encrypt(&plain, &key, Some(iv), None).unwrap());
        assert_eq!(enc.len(), 32);
        assert_eq!(enc[..4], [0x76, 0x49, 0xab, 0xac]);
        assert_eq!(bytes(aes_cbc_decrypt(&enc, &key, Some(iv)).unwrap()), plain);
        // IV in front: kept on encode
        let pre = bytes(aes_cbc_encrypt(b"{\"a\":1}", &key, None, None).unwrap());
        assert_eq!(pre.len(), 32);
        assert_eq!(bytes(aes_cbc_decrypt(&pre, &key, None).unwrap()), b"{\"a\":1}");
        assert_eq!(bytes(aes_cbc_encrypt(b"{\"a\":1}", &key, None, Some(&pre)).unwrap()), pre);
    }

    #[test]
    fn godot_key_is_md5_hex() {
        assert_eq!(&godot_key("abc"), b"900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn godot_roundtrip_both_versions() {
        let key = godot_key("pass");
        for v in [3, 4] {
            for plain in [&b""[..], b"x", b"[section]\nkey=1\n", &[7u8; 33][..]] {
                let enc = bytes(godot_encrypt(plain, &key, v, None).unwrap());
                assert_eq!(bytes(godot_decrypt(&enc, &key, v).unwrap()), plain);
                // same IV again gives the same file
                let again = bytes(godot_encrypt(plain, &key, v, Some(&enc)).unwrap());
                assert_eq!(again, enc);
                // an empty file has nothing to check the key against
                if !plain.is_empty() {
                    assert!(godot_decrypt(&enc, &godot_key("nope"), v).is_err());
                }
            }
        }
    }

    #[test]
    fn godot_cfb_matches_mbedtls() {
        // CFB-128 of one zero block is AES(iv), check against ECB of the IV.
        let key = godot_key("k");
        let c = aes256(&key).unwrap();
        let iv = [9u8; 16];
        let mut d = [0u8; 16];
        cfb(&c, &iv, &mut d, true);
        let mut e = GenericArray::from(iv);
        c.encrypt_block(&mut e);
        assert_eq!(&d[..], e.as_slice());
    }

    #[test]
    fn es3_roundtrip() {
        for plain in [&b""[..], b"{\"a\":1}", &[1u8; 16][..]] {
            let enc = bytes(es3_encrypt(plain, "secret", None).unwrap());
            assert_eq!(enc.len() % 16, 0);
            assert_eq!(bytes(es3_decrypt(&enc, "secret").unwrap()), plain);
            assert_eq!(bytes(es3_encrypt(plain, "secret", Some(&enc)).unwrap()), enc);
            assert!(es3_decrypt(&enc, "other").is_err());
        }
    }

    #[test]
    fn crc32_check_values() {
        // CRC-32/ISO-HDLC of "123456789"
        assert_eq!(crc32(b"123456789", 0xEDB8_8320, 0xFFFF_FFFF, 0xFFFF_FFFF, false), 0xCBF4_3926);
        let oc = Crc::new(0x58E6_D9AF, 3_605_721_660, 0, true, None, 0).unwrap();
        let f = bytes(oc.append(b"abc"));
        assert_eq!(bytes(oc.strip(&f).unwrap()), b"abc");
        let mut bad = f.clone();
        bad[0] ^= 1;
        assert!(oc.strip(&bad).is_err());
    }

    #[test]
    fn crc32_custom_table_and_skip() {
        let std = Crc::new(0xEDB8_8320, 0xFFFF_FFFF, 0xFFFF_FFFF, false, None, 0).unwrap();
        let given = Crc::new(0, 0xFFFF_FFFF, 0xFFFF_FFFF, false, Some(&std.table), 4).unwrap();
        // skip leaves the header out of the sum, and it is kept in the data
        assert_eq!(given.sum(b"HEAD123456789"), 0xCBF4_3926);
        let f = bytes(given.append(b"HEAD123456789"));
        assert_eq!(bytes(given.strip(&f).unwrap()), b"HEAD123456789");
        assert!(Crc::new(0, 0, 0, false, Some(&[1, 2]), 0).is_err());
    }

    #[test]
    fn password_derive_bytes_like_dotnet() {
        // 2 iterations: base = SHA1(password + salt); then SHA1(base),
        // SHA1("1" + base), ...
        use sha1::{Digest as _, Sha1};
        let base = Sha1::new().chain_update(b"pw").chain_update(b"salt").finalize();
        let k = password_derive_bytes(b"pw", b"salt", 2, 32);
        assert_eq!(&k[..20], Sha1::digest(base).as_slice());
        let mut h = Sha1::new();
        h.update(b"1");
        h.update(base);
        assert_eq!(&k[20..], &h.finalize()[..12]);
        let key = dotnet_aes_key("pw", "salt", 2, 256).unwrap();
        let enc = bytes(dotnet_aes_encrypt(b"{}", &key, None).unwrap());
        assert_eq!(bytes(dotnet_aes_decrypt(&enc, &key).unwrap()), b"{}");
        assert_eq!(bytes(dotnet_aes_encrypt(b"{}", &key, Some(&enc)).unwrap()), enc);
    }

    #[test]
    fn hash_prefix_roundtrip() {
        let body = "0_12#0#15\nNAŠEL;x";
        let ascii: Vec<u8> = "0_12#0#15\nNA?EL;x".bytes().collect();
        let file = format!("{}#0#1772965798@{body}", hex_digest("md5", &ascii, true).unwrap());
        let Data::Text(b) = hash_prefix_decode(&file, "md5", "@", true, true).unwrap() else { unreachable!() };
        assert_eq!(b, body);
        let Data::Text(again) = hash_prefix_encode(&b, "md5", "@", true, true, Some(&file)).unwrap() else { unreachable!() };
        assert_eq!(again, file);
        let Data::Text(edited) = hash_prefix_encode("other", "md5", "@", true, true, Some(&file)).unwrap() else { unreachable!() };
        assert!(edited.ends_with("#0#1772965798@other"));
        assert!(hash_prefix_decode(&edited, "md5", "@", true, true).is_ok());
        assert!(hash_prefix_decode(&file.replace("x", "y"), "md5", "@", true, true).is_err());
    }

    #[test]
    fn es3_known_vector() {
        // PBKDF2-HMAC-SHA1, RFC 6070 vector 1 (first 16 bytes).
        let mut k = [0u8; 16];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(b"password", b"salt", 1, &mut k);
        assert_eq!(k[..4], [0x0c, 0x60, 0xc8, 0x0f]);
    }
}
