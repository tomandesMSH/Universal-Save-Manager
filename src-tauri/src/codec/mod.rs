//! Codec pipelines.
//!
//! A save is decoded by running its bytes through a list of stages declared in
//! the game's plugin manifest, e.g. `["dotnet_string", "utf8", "jsab_json"]`.
//! Each stage turns one representation into the next (bytes -> text -> JSON).
//! Encoding runs the stages backwards. Every stage gets the input it saw during
//! decoding (`prev`), so it can put back what it stripped: a BOM, a header,
//! the original indentation, the bytes a struct layout doesn't describe.

mod amf3;
mod basic;
mod cin;
mod defold;
mod hades;
mod sqlite;
mod crypto;
mod godot;
mod gvas;
mod jsab;
mod klei;
mod layout;
mod nrbf;
mod odin;
mod pse;
mod sol;

use anyhow::{bail, Result};
use serde::Deserialize;
use serde_json::Value;

pub use layout::{RecordField, StructField};

#[derive(Debug, Clone, PartialEq)]
pub enum Data {
    Bytes(Vec<u8>),
    Text(String),
    Value(Value),
}

impl Data {
    pub fn kind(&self) -> &'static str {
        match self {
            Data::Bytes(_) => "bytes",
            Data::Text(_) => "text",
            Data::Value(_) => "json",
        }
    }
}

/// One stage as written in a manifest.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "codec", rename_all = "snake_case", deny_unknown_fields)]
pub enum Stage {
    /// bytes -> text. Strips a UTF-8 BOM and restores it on encode.
    Utf8,
    /// bytes -> text. One char per byte (ISO-8859-1), always lossless; for
    /// files that aren't valid UTF-8.
    Latin1,
    /// bytes -> text. UTF-16 little endian; keeps a BOM if there was one.
    Utf16le,
    /// text -> text. Moves every character by `by` code points (and back
    /// on encode).
    CharShift { by: i32 },
    /// text -> json. Keeps compact vs. pretty form and indentation.
    Json,
    /// text -> json. Odin Serializer JSON (Unity): bare `$iref:N`
    /// references become strings and go back bare; Odin's layout is kept.
    OdinJson,
    /// text -> json. JSON with bare `NaN`, `Infinity` and `-Infinity`
    /// (Newtonsoft, Python); they show as strings and go back bare.
    LooseJson,
    /// bytes -> bytes. .NET BinaryWriter string: 7-bit varint length prefix.
    DotnetString,
    /// text -> json. One string per line, for line-based saves (GameMaker
    /// and similar). Line endings and a trailing newline are kept.
    Lines,
    /// text -> json. Just Shapes & Beats obfuscated JSON.
    JsabJson,
    /// text -> bytes. `url_safe = true` for the `-_` alphabet. Padding is
    /// optional on decode and kept as the original had it.
    Base64 {
        #[serde(default)]
        url_safe: bool,
    },
    /// bytes -> bytes.
    Zlib,
    /// bytes -> bytes.
    Gzip,
    /// bytes -> bytes. Repeating-key XOR; `key` as text or `key_hex`. With
    /// `blocks = n`, the data is cut into n equal blocks (any remainder is the
    /// tail) and the key covers only the start of each block.
    Xor {
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        key_hex: Option<String>,
        #[serde(default)]
        blocks: Option<usize>,
    },
    /// bytes -> bytes. Drops a fixed-size header (`bytes`) and trailer
    /// (`tail`) and puts both back on encode.
    Skip {
        #[serde(default)]
        bytes: usize,
        #[serde(default)]
        tail: usize,
    },
    /// bytes -> bytes. AES in ECB mode with PKCS#7 padding; 16/24/32-byte
    /// key as text (`key`) or hex (`key_hex`).
    AesEcb {
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        key_hex: Option<String>,
    },
    /// bytes -> bytes. AES in CBC mode with PKCS#7 padding; key as text
    /// (`key`) or hex (`key_hex`). A fixed IV as text (`iv`) or hex
    /// (`iv_hex`); without one the IV is the first 16 bytes of the data and
    /// is kept on encode.
    AesCbc {
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        key_hex: Option<String>,
        #[serde(default)]
        iv: Option<String>,
        #[serde(default)]
        iv_hex: Option<String>,
    },
    /// bytes -> json. Named fields at fixed offsets; unknown bytes are kept.
    Struct { fields: Vec<StructField> },
    /// bytes -> json. Named fields one after another (numbers and
    /// length-prefixed strings); bytes after the last field are kept.
    Record { fields: Vec<RecordField> },
    /// bytes -> json. Godot's binary Variant (`store_var`, `var_to_bytes`);
    /// `version` 3 or 4, `length_prefix` for the u32 that `store_var` writes
    /// first.
    GodotVariant {
        version: u8,
        #[serde(default)]
        length_prefix: bool,
    },
    /// bytes -> bytes. Godot `FileAccessEncrypted` ("GDEC"), from
    /// `open_encrypted_with_pass` / `save_encrypted_pass` (`password`) or
    /// `open_encrypted` (`key_hex`, 32 bytes). `version` 4 (default, AES-CFB)
    /// or 3 (AES-ECB).
    GodotEncrypted {
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        key_hex: Option<String>,
        #[serde(default = "godot_default_version")]
        version: u8,
    },
    /// bytes -> bytes. Easy Save 3 AES encryption with `password`. Data that
    /// Easy Save also gzipped is unpacked, and packed again on encode.
    Es3 { password: String },
    /// bytes -> json. One AMF3 value (Flash / AIR `writeObject`).
    Amf3,
    /// bytes -> json. Flash / AIR local SharedObject (`.sol`) with AMF0 or
    /// AMF3 values: `{"name", "amf", "data"}`.
    Sol,
    /// bytes -> json. .NET BinaryFormatter stream (MS-NRBF), kept record by
    /// record.
    Nrbf,
    /// bytes -> bytes. "PSE savegame" container (Polda 7): header with the
    /// sizes, zlib, XOR 0x6A. The sizes are rewritten on encode.
    PseSavegame,
    /// bytes -> json. The `[size][name\0][value]` entries inside a PSE
    /// savegame; single-varint values as numbers, others as `{"$hex"}`.
    PseEntries,
    /// bytes -> json. Forager `.cin` save: chunk container with a key table
    /// and typed records.
    ForagerCin,
    /// bytes -> bytes. Klei persistent string (Don't Starve Together):
    /// `KLEI     1D`, base64, a size header and zlib. The sizes are written
    /// fresh on encode.
    Klei,
    /// bytes -> json. Defold `sys.save` Lua table ("HDTB").
    DefoldTable,
    /// bytes -> json. Hades `.sav`: SGB1 header, adler32 and an LZ4 block of
    /// luabins Lua state.
    HadesSav,
    /// bytes -> json. SQLite database; key/value tables as JSON objects.
    SqliteKv,
    /// bytes -> json. Unreal Engine GVAS save (UE 4 and 5 before 5.4).
    Gvas,
    /// text -> text. A header that starts with the hex hash of the data
    /// after `separator` (Chants of Sennaar: `MD5#version#date@data`). The
    /// hash is checked on decode and written fresh on encode; the rest of
    /// the header is kept.
    HashPrefix {
        #[serde(default = "hash_default_algo")]
        hash: String,
        separator: String,
        #[serde(default = "default_true")]
        uppercase: bool,
        /// Hash the text as .NET `Encoding.ASCII` would (non-ASCII as `?`).
        #[serde(default)]
        ascii: bool,
    },
    /// bytes -> bytes. .NET `RijndaelManaged` CBC with the key from
    /// `PasswordDeriveBytes(password, salt, SHA1, iterations)` and the IV in
    /// the first 16 bytes. `password` may hold `{folder}`, the name of the
    /// save's folder (often a Steam ID).
    DotnetAes {
        password: String,
        salt: String,
        #[serde(default = "dotnet_default_iterations")]
        iterations: u32,
        #[serde(default = "dotnet_default_key_size")]
        key_size: usize,
    },
    /// bytes -> bytes. Checks and strips a 4-byte little-endian CRC-32 at the
    /// end, and appends a fresh one on encode.
    Crc32 {
        #[serde(default = "crc_default_poly")]
        poly: u32,
        #[serde(default = "crc_default_init")]
        init: u32,
        #[serde(default = "crc_default_init")]
        xor_out: u32,
        #[serde(default)]
        no_shift: bool,
        /// The whole 256-entry table, for games whose table is not made from
        /// a polynomial.
        #[serde(default)]
        table: Option<Vec<u32>>,
        /// Leading bytes that the checksum does not cover.
        #[serde(default)]
        skip: usize,
    },
}

fn hash_default_algo() -> String {
    "md5".into()
}
fn default_true() -> bool {
    true
}
fn dotnet_default_iterations() -> u32 {
    100
}
fn dotnet_default_key_size() -> usize {
    256
}
fn crc_default_poly() -> u32 {
    0xEDB8_8320
}
fn crc_default_init() -> u32 {
    0xFFFF_FFFF
}

fn godot_default_version() -> u8 {
    4
}

fn fixed_iv(iv: &Option<String>, iv_hex: &Option<String>) -> Result<Option<[u8; 16]>> {
    if iv.is_none() && iv_hex.is_none() {
        return Ok(None);
    }
    let b = basic::key_bytes(iv, iv_hex)?;
    match <[u8; 16]>::try_from(b.as_slice()) {
        Ok(a) => Ok(Some(a)),
        Err(_) => bail!("aes_cbc IV must be 16 bytes, got {}", b.len()),
    }
}

fn godot_key(password: &Option<String>, key_hex: &Option<String>) -> Result<Vec<u8>> {
    match (password, key_hex) {
        (Some(p), None) => Ok(crypto::godot_key(p).to_vec()),
        (None, Some(_)) => basic::key_bytes(&None, key_hex),
        _ => bail!("godot_encrypted needs exactly one of `password` and `key_hex`"),
    }
}

/// Accepts either `"utf8"` or `{ codec = "xor", key = "abc" }`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum StageSpec {
    Name(String),
    Full(Stage),
}

impl StageSpec {
    pub fn resolve(&self) -> Result<Stage> {
        match self {
            StageSpec::Full(s) => Ok(s.clone()),
            StageSpec::Name(n) => serde_json::from_value(serde_json::json!({ "codec": n }))
                .map_err(|e| anyhow::anyhow!("codec `{n}`: {e}")),
        }
    }
}

impl Stage {
    pub fn name(&self) -> &'static str {
        match self {
            Stage::Utf8 => "utf8",
            Stage::Latin1 => "latin1",
            Stage::Utf16le => "utf16le",
            Stage::CharShift { .. } => "char_shift",
            Stage::Json => "json",
            Stage::OdinJson => "odin_json",
            Stage::LooseJson => "loose_json",
            Stage::DotnetString => "dotnet_string",
            Stage::JsabJson => "jsab_json",
            Stage::Lines => "lines",
            Stage::Base64 { .. } => "base64",
            Stage::Zlib => "zlib",
            Stage::Gzip => "gzip",
            Stage::Xor { .. } => "xor",
            Stage::Skip { .. } => "skip",
            Stage::AesEcb { .. } => "aes_ecb",
            Stage::AesCbc { .. } => "aes_cbc",
            Stage::Struct { .. } => "struct",
            Stage::Record { .. } => "record",
            Stage::GodotVariant { .. } => "godot_variant",
            Stage::GodotEncrypted { .. } => "godot_encrypted",
            Stage::Es3 { .. } => "es3",
            Stage::Amf3 => "amf3",
            Stage::Sol => "sol",
            Stage::Nrbf => "nrbf",
            Stage::PseSavegame => "pse_savegame",
            Stage::PseEntries => "pse_entries",
            Stage::ForagerCin => "forager_cin",
            Stage::Klei => "klei",
            Stage::DefoldTable => "defold_table",
            Stage::HadesSav => "hades_sav",
            Stage::SqliteKv => "sqlite_kv",
            Stage::Gvas => "gvas",
            Stage::HashPrefix { .. } => "hash_prefix",
            Stage::DotnetAes { .. } => "dotnet_aes",
            Stage::Crc32 { .. } => "crc32",
        }
    }

    fn decode(&self, input: &Data) -> Result<Data> {
        match self {
            Stage::Utf8 => basic::utf8_decode(bytes(self, input)?),
            Stage::Latin1 => basic::latin1_decode(bytes(self, input)?),
            Stage::Utf16le => basic::utf16le_decode(bytes(self, input)?),
            Stage::CharShift { by } => basic::char_shift(text(self, input)?, *by as i64),
            Stage::Json => basic::json_decode(text(self, input)?),
            Stage::OdinJson => odin::decode(text(self, input)?),
            Stage::LooseJson => odin::loose_decode(text(self, input)?),
            Stage::DotnetString => basic::dotnet_decode(bytes(self, input)?),
            Stage::JsabJson => jsab::decode(text(self, input)?),
            Stage::Lines => basic::lines_decode(text(self, input)?),
            Stage::Base64 { url_safe } => basic::base64_decode(text(self, input)?, *url_safe),
            Stage::Zlib => basic::zlib_decode(bytes(self, input)?),
            Stage::Gzip => basic::gzip_decode(bytes(self, input)?),
            Stage::Xor { key, key_hex, blocks } => {
                basic::xor(bytes(self, input)?, &basic::key_bytes(key, key_hex)?, *blocks)
            }
            Stage::Skip { bytes: n, tail } => basic::skip_decode(bytes(self, input)?, *n, *tail),
            Stage::AesEcb { key, key_hex } => {
                basic::aes_ecb_decrypt(bytes(self, input)?, &basic::key_bytes(key, key_hex)?)
            }
            Stage::AesCbc { key, key_hex, iv, iv_hex } => crypto::aes_cbc_decrypt(
                bytes(self, input)?,
                &basic::key_bytes(key, key_hex)?,
                fixed_iv(iv, iv_hex)?,
            ),
            Stage::Struct { fields } => layout::decode(bytes(self, input)?, fields),
            Stage::Record { fields } => layout::record_decode(bytes(self, input)?, fields),
            Stage::GodotVariant { version, length_prefix } => {
                Ok(Data::Value(godot::decode(bytes(self, input)?, *version, *length_prefix)?))
            }
            Stage::GodotEncrypted { password, key_hex, version } => {
                crypto::godot_decrypt(bytes(self, input)?, &godot_key(password, key_hex)?, *version)
            }
            Stage::Amf3 => Ok(Data::Value(amf3::decode(bytes(self, input)?)?)),
            Stage::Sol => Ok(Data::Value(sol::decode(bytes(self, input)?)?)),
            Stage::Nrbf => Ok(Data::Value(nrbf::decode(bytes(self, input)?)?)),
            Stage::PseSavegame => pse::savegame_decode(bytes(self, input)?),
            Stage::PseEntries => Ok(Data::Value(pse::entries_decode(bytes(self, input)?)?)),
            Stage::ForagerCin => Ok(Data::Value(cin::decode(bytes(self, input)?)?)),
            Stage::Klei => klei::decode(bytes(self, input)?),
            Stage::DefoldTable => Ok(Data::Value(defold::decode(bytes(self, input)?)?)),
            Stage::HadesSav => Ok(Data::Value(hades::decode(bytes(self, input)?)?)),
            Stage::SqliteKv => Ok(Data::Value(sqlite::decode(bytes(self, input)?)?)),
            Stage::Gvas => Ok(Data::Value(gvas::decode(bytes(self, input)?)?)),
            Stage::HashPrefix { hash, separator, uppercase, ascii } => {
                crypto::hash_prefix_decode(text(self, input)?, hash, separator, *uppercase, *ascii)
            }
            Stage::DotnetAes { password, salt, iterations, key_size } => crypto::dotnet_aes_decrypt(
                bytes(self, input)?,
                &crypto::dotnet_aes_key(password, salt, *iterations, *key_size)?,
            ),
            Stage::Crc32 { poly, init, xor_out, no_shift, table, skip } => {
                crypto::Crc::new(*poly, *init, *xor_out, *no_shift, table.as_deref(), *skip)?.strip(bytes(self, input)?)
            }
            Stage::Es3 { password } => match crypto::es3_decrypt(bytes(self, input)?, password)? {
                Data::Bytes(b) if b.starts_with(&[0x1f, 0x8b]) => basic::gzip_decode(&b),
                d => Ok(d),
            },
        }
    }

    fn encode(&self, output: Data, prev: Option<&Data>) -> Result<Data> {
        let prev_bytes = || match prev {
            Some(Data::Bytes(b)) => Some(b.as_slice()),
            _ => None,
        };
        let prev_text = || match prev {
            Some(Data::Text(t)) => Some(t.as_str()),
            _ => None,
        };
        match self {
            Stage::Utf8 => basic::utf8_encode(into_text(self, output)?, prev_bytes()),
            Stage::Latin1 => basic::latin1_encode(&into_text(self, output)?),
            Stage::Utf16le => basic::utf16le_encode(&into_text(self, output)?, prev_bytes()),
            Stage::CharShift { by } => basic::char_shift(&into_text(self, output)?, -(*by as i64)),
            Stage::Json => basic::json_encode(&into_value(self, output)?, prev_text()),
            Stage::OdinJson => odin::encode(&into_value(self, output)?, prev_text()),
            Stage::LooseJson => odin::loose_encode(&into_value(self, output)?, prev_text()),
            Stage::DotnetString => basic::dotnet_encode(into_bytes(self, output)?),
            Stage::JsabJson => jsab::encode(&into_value(self, output)?),
            Stage::Lines => basic::lines_encode(&into_value(self, output)?, prev_text()),
            Stage::Base64 { url_safe } => basic::base64_encode(&into_bytes(self, output)?, *url_safe, prev_text()),
            Stage::Zlib => basic::zlib_encode(&into_bytes(self, output)?),
            Stage::Gzip => basic::gzip_encode(&into_bytes(self, output)?),
            Stage::Xor { key, key_hex, blocks } => {
                basic::xor(&into_bytes(self, output)?, &basic::key_bytes(key, key_hex)?, *blocks)
            }
            Stage::Skip { bytes: n, tail } => {
                basic::skip_encode(into_bytes(self, output)?, *n, *tail, prev_bytes())
            }
            Stage::AesEcb { key, key_hex } => {
                basic::aes_ecb_encrypt(&into_bytes(self, output)?, &basic::key_bytes(key, key_hex)?)
            }
            Stage::AesCbc { key, key_hex, iv, iv_hex } => crypto::aes_cbc_encrypt(
                &into_bytes(self, output)?,
                &basic::key_bytes(key, key_hex)?,
                fixed_iv(iv, iv_hex)?,
                prev_bytes(),
            ),
            Stage::Struct { fields } => {
                layout::encode(&into_value(self, output)?, fields, prev_bytes())
            }
            Stage::Record { fields } => {
                layout::record_encode(&into_value(self, output)?, fields, prev_bytes())
            }
            Stage::GodotVariant { version, length_prefix } => {
                Ok(Data::Bytes(godot::encode(&into_value(self, output)?, *version, *length_prefix)?))
            }
            Stage::GodotEncrypted { password, key_hex, version } => crypto::godot_encrypt(
                &into_bytes(self, output)?,
                &godot_key(password, key_hex)?,
                *version,
                prev_bytes(),
            ),
            Stage::Amf3 => Ok(Data::Bytes(amf3::encode(&into_value(self, output)?)?)),
            Stage::Sol => Ok(Data::Bytes(sol::encode(&into_value(self, output)?)?)),
            Stage::Nrbf => Ok(Data::Bytes(nrbf::encode(&into_value(self, output)?)?)),
            Stage::PseSavegame => pse::savegame_encode(&into_bytes(self, output)?, prev_bytes()),
            Stage::PseEntries => Ok(Data::Bytes(pse::entries_encode(&into_value(self, output)?)?)),
            Stage::ForagerCin => Ok(Data::Bytes(cin::encode(&into_value(self, output)?)?)),
            Stage::Klei => klei::encode(&into_bytes(self, output)?, prev_bytes()),
            Stage::DefoldTable => Ok(Data::Bytes(defold::encode(&into_value(self, output)?)?)),
            Stage::HadesSav => Ok(Data::Bytes(hades::encode(&into_value(self, output)?)?)),
            Stage::SqliteKv => Ok(Data::Bytes(sqlite::encode(&into_value(self, output)?, prev_bytes())?)),
            Stage::Gvas => Ok(Data::Bytes(gvas::encode(&into_value(self, output)?)?)),
            Stage::HashPrefix { hash, separator, uppercase, ascii } => crypto::hash_prefix_encode(
                &into_text(self, output)?,
                hash,
                separator,
                *uppercase,
                *ascii,
                prev_text(),
            ),
            Stage::DotnetAes { password, salt, iterations, key_size } => crypto::dotnet_aes_encrypt(
                &into_bytes(self, output)?,
                &crypto::dotnet_aes_key(password, salt, *iterations, *key_size)?,
                prev_bytes(),
            ),
            Stage::Crc32 { poly, init, xor_out, no_shift, table, skip } => {
                Ok(crypto::Crc::new(*poly, *init, *xor_out, *no_shift, table.as_deref(), *skip)?
                    .append(&into_bytes(self, output)?))
            }
            Stage::Es3 { password } => {
                let mut plain = into_bytes(self, output)?;
                let gzipped = prev_bytes()
                    .and_then(|p| crypto::es3_decrypt(p, password).ok())
                    .is_some_and(|d| matches!(d, Data::Bytes(b) if b.starts_with(&[0x1f, 0x8b])));
                if gzipped {
                    plain = into_bytes(self, basic::gzip_encode(&plain)?)?;
                }
                crypto::es3_encrypt(&plain, password, prev_bytes())
            }
        }
    }
}

fn bytes<'a>(s: &Stage, d: &'a Data) -> Result<&'a [u8]> {
    match d {
        Data::Bytes(b) => Ok(b),
        other => bail!("`{}` expects bytes, got {}", s.name(), other.kind()),
    }
}
fn text<'a>(s: &Stage, d: &'a Data) -> Result<&'a str> {
    match d {
        Data::Text(t) => Ok(t),
        other => bail!("`{}` expects text, got {}", s.name(), other.kind()),
    }
}
fn into_bytes(s: &Stage, d: Data) -> Result<Vec<u8>> {
    match d {
        Data::Bytes(b) => Ok(b),
        other => bail!("`{}` encode expects bytes, got {}", s.name(), other.kind()),
    }
}
fn into_text(s: &Stage, d: Data) -> Result<String> {
    match d {
        Data::Text(t) => Ok(t),
        other => bail!("`{}` encode expects text, got {}", s.name(), other.kind()),
    }
}
fn into_value(s: &Stage, d: Data) -> Result<Value> {
    match d {
        Data::Value(v) => Ok(v),
        other => bail!("`{}` encode expects json, got {}", s.name(), other.kind()),
    }
}

#[derive(Debug, Clone)]
pub struct Pipeline {
    pub stages: Vec<Stage>,
}

pub struct Decoded {
    pub data: Data,
    /// `inputs[i]` is what stage `i` received while decoding.
    pub inputs: Vec<Data>,
}

impl Pipeline {
    pub fn new(specs: &[StageSpec]) -> Result<Self> {
        let stages = specs.iter().map(|s| s.resolve()).collect::<Result<_>>()?;
        Ok(Self { stages })
    }

    pub fn decode(&self, raw: &[u8]) -> Result<Decoded> {
        let mut data = Data::Bytes(raw.to_vec());
        let mut inputs = Vec::with_capacity(self.stages.len());
        for (i, stage) in self.stages.iter().enumerate() {
            let next = stage
                .decode(&data)
                .map_err(|e| e.context(format!("decode stage {} (`{}`)", i + 1, stage.name())))?;
            inputs.push(std::mem::replace(&mut data, next));
        }
        Ok(Decoded { data, inputs })
    }

    /// Encode `data` back to file bytes. `inputs` come from decoding the file
    /// being replaced; without them stages fall back to defaults.
    pub fn encode(&self, data: Data, inputs: Option<&[Data]>) -> Result<Vec<u8>> {
        let mut cur = data;
        for (i, stage) in self.stages.iter().enumerate().rev() {
            let prev = inputs.and_then(|v| v.get(i));
            cur = stage
                .encode(cur, prev)
                .map_err(|e| e.context(format!("encode stage {} (`{}`)", i + 1, stage.name())))?;
        }
        match cur {
            Data::Bytes(b) => Ok(b),
            other => bail!("pipeline must end in bytes, got {}", other.kind()),
        }
    }

    /// The pipeline for one file. Passwords can name parts of the file's
    /// path: `{folder}` is the folder holding it, `{file_digits}` the last
    /// run of digits in its name (a Steam ID in `save_76561....sav`). A
    /// number can be XORed first, `{file_digits^2025}`, as some games do.
    pub fn for_file(&self, file: &std::path::Path) -> Pipeline {
        let folder = file
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = file.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let digits = regex::Regex::new(r"\d+")
            .unwrap()
            .find_iter(&stem)
            .last()
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let re = regex::Regex::new(r"\{(folder|file_digits)(?:\^(\d+))?\}").unwrap();
        let fill = |s: &mut String| {
            if !s.contains('{') {
                return;
            }
            *s = re
                .replace_all(s, |c: &regex::Captures| {
                    let v = if &c[1] == "folder" { &folder } else { &digits };
                    match c.get(2).and_then(|x| x.as_str().parse::<u64>().ok()) {
                        Some(x) => v.parse::<u64>().map(|n| (n ^ x).to_string()).unwrap_or_default(),
                        None => v.clone(),
                    }
                })
                .into_owned();
        };
        let mut p = self.clone();
        for st in &mut p.stages {
            match st {
                Stage::DotnetAes { password, .. } | Stage::Es3 { password } => fill(password),
                Stage::GodotEncrypted { password: Some(pw), .. } => fill(pw),
                _ => {}
            }
        }
        p
    }

    /// Kind of data the editor gets: "bytes", "text" or "json".
    pub fn output_kind(&self) -> &'static str {
        match self.stages.last() {
            None => "bytes",
            Some(Stage::Utf8) | Some(Stage::Latin1) | Some(Stage::Utf16le) | Some(Stage::CharShift { .. }) | Some(Stage::HashPrefix { .. }) => "text",
            Some(Stage::Base64 { .. }) | Some(Stage::DotnetString) | Some(Stage::AesEcb { .. }) | Some(Stage::AesCbc { .. }) | Some(Stage::Zlib)
            | Some(Stage::Gzip) | Some(Stage::Xor { .. }) | Some(Stage::Skip { .. })
            | Some(Stage::GodotEncrypted { .. }) | Some(Stage::Es3 { .. })
            | Some(Stage::DotnetAes { .. }) | Some(Stage::Crc32 { .. }) | Some(Stage::PseSavegame) | Some(Stage::Klei) => "bytes",
            Some(Stage::Json) | Some(Stage::OdinJson) | Some(Stage::LooseJson) | Some(Stage::JsabJson) | Some(Stage::Lines) | Some(Stage::Struct { .. }) | Some(Stage::Record { .. })
            | Some(Stage::GodotVariant { .. }) | Some(Stage::Amf3) | Some(Stage::Sol) | Some(Stage::Nrbf) | Some(Stage::PseEntries) | Some(Stage::ForagerCin) | Some(Stage::DefoldTable) | Some(Stage::HadesSav) | Some(Stage::SqliteKv) | Some(Stage::Gvas) => "json",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe(names: &[&str]) -> Pipeline {
        Pipeline::new(&names.iter().map(|n| StageSpec::Name(n.to_string())).collect::<Vec<_>>())
            .unwrap()
    }

    #[test]
    fn json_roundtrip_keeps_form() {
        let p = pipe(&["utf8", "json"]);
        for src in [
            "{\"a\":1,\"z\":[1,2.50,76561197960287930],\"b\":\"x\"}",
            "{\n    \"a\": 1,\n    \"b\": [\n        true\n    ]\n}\n",
            "\u{feff}{\n\t\"a\": 1.0\n}",
            "{\"t\":3.4028234663852887e38,\"u\":1e-7,\"s\":\"e+1\"}",
            "{\"t\":3.4028234663852886E+38,\"u\":1E-07}",
            "{\"t\":1e+38}",
            // no indent (Nodebuster), CRLF (Unity on Windows)
            "{\n\"a\": {\n\"b\": false\n},\n\"c\": [\n1\n]\n}",
            "{\r\n  \"a\": [\r\n    1,\r\n    \"x\\ny\"\r\n  ]\r\n}\r\n",
        ] {
            let d = p.decode(src.as_bytes()).unwrap();
            let out = p.encode(d.data, Some(&d.inputs)).unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), src);
        }
    }

    #[test]
    fn lines_roundtrip() {
        let p = pipe(&["utf8", "lines"]);
        for src in ["NAME\r\nB\r\n\r\n1 \r\n", "a\nb", ""] {
            let d = p.decode(src.as_bytes()).unwrap();
            let out = p.encode(d.data, Some(&d.inputs)).unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), src);
        }
    }

    #[test]
    fn folder_placeholder_fills_passwords() {
        let p = Pipeline::new(&[StageSpec::Full(Stage::DotnetAes {
            password: "id-{folder}".into(),
            salt: "s".into(),
            iterations: 2,
            key_size: 256,
        })])
        .unwrap();
        let f = p.for_file(std::path::Path::new("/saves/7656/Meta.save"));
        assert!(matches!(&f.stages[0], Stage::DotnetAes { password, .. } if password == "id-7656"));
        let p = Pipeline::new(&[StageSpec::Full(Stage::GodotEncrypted {
            password: Some("{file_digits^2025}/{file_digits}".into()),
            key_hex: None,
            version: 4,
        })])
        .unwrap();
        let f = p.for_file(std::path::Path::new("/saves/game_steam_76561190000000000.sav"));
        let want = format!("{}/76561190000000000", 76561190000000000u64 ^ 2025);
        assert!(matches!(&f.stages[0], Stage::GodotEncrypted { password: Some(pw), .. } if *pw == want));
    }

    #[test]
    fn es3_unpacks_gzip_and_packs_it_again() {
        let p = Pipeline::new(&[
            StageSpec::Full(Stage::Es3 { password: "pw".into() }),
            StageSpec::Name("utf8".into()),
        ])
        .unwrap();
        let gz = match basic::gzip_encode(b"{\"a\" : 1}").unwrap() {
            Data::Bytes(b) => b,
            _ => unreachable!(),
        };
        let file = match crypto::es3_encrypt(&gz, "pw", None).unwrap() {
            Data::Bytes(b) => b,
            _ => unreachable!(),
        };
        let d = p.decode(&file).unwrap();
        assert_eq!(d.data, Data::Text("{\"a\" : 1}".into()));
        let out = p.encode(Data::Text("{\"a\" : 2}".into()), Some(&d.inputs)).unwrap();
        let inner = crypto::es3_decrypt(&out, "pw").unwrap();
        assert!(matches!(inner, Data::Bytes(ref b) if b.starts_with(&[0x1f, 0x8b])));
        assert_eq!(p.decode(&out).unwrap().data, Data::Text("{\"a\" : 2}".into()));
    }

    #[test]
    fn layered_roundtrip() {
        let p = Pipeline::new(&[
            StageSpec::Name("utf8".into()),
            StageSpec::Full(Stage::Base64 { url_safe: true }),
            StageSpec::Full(Stage::AesEcb { key: Some("0123456789abcdef".into()), key_hex: None }),
            StageSpec::Full(Stage::Skip { bytes: 0, tail: 0 }),
            StageSpec::Name("zlib".into()),
            StageSpec::Full(Stage::Xor { key: Some("k3y".into()), key_hex: None, blocks: None }),
            StageSpec::Name("utf8".into()),
            StageSpec::Name("json".into()),
        ])
        .unwrap();
        let json = serde_json::json!({"gold": 10, "name": "x"});
        let file = p.encode(Data::Value(json.clone()), None).unwrap();
        let back = p.decode(&file).unwrap();
        assert_eq!(back.data, Data::Value(json));
    }
}
