//! JSON with bare tokens that standard JSON lacks (text -> json).
//!
//! - `odin_json`: the Odin Serializer's JSON (Unity). Bare references
//!   such as `$iref:8` become the strings `"$iref:8"`; empty arrays and
//!   objects are written over two lines the way Odin writes them.
//! - `loose_json`: JSON with bare `NaN`, `Infinity` and `-Infinity`
//!   (Newtonsoft, Python); they become those strings.
//!
//! On encode the strings go back bare. A file that already holds such a
//! string as real text is refused, since it couldn't be told apart.

use anyhow::{bail, Result};

use super::{basic, Data};
use serde_json::Value;

const REFS: [&str; 4] = ["$iref:", "$eref:", "$guidref:", "$strref:"];

fn odin_token(s: &str) -> bool {
    REFS.iter().any(|r| s.starts_with(r)) && !s.contains(['"', '\\'])
}

fn loose_token(s: &str) -> bool {
    matches!(s, "NaN" | "Infinity" | "-Infinity")
}

/// End of the string starting at `b[i] == '"'`, just past the closing quote.
fn string_end(b: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < b.len() && b[i] != b'"' {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    (i + 1).min(b.len())
}

/// Whether the string ending at `end` is an object key.
fn is_key(b: &[u8], end: usize) -> bool {
    b[end..].iter().find(|c| !c.is_ascii_whitespace()) == Some(&b':')
}

/// Quote the bare tokens so the text is JSON.
fn wrap(t: &str, name: &str, token: fn(&str) -> bool) -> Result<String> {
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len() + 64);
    let (mut i, mut last) = (0, 0);
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            let end = string_end(b, i);
            let body = t.get(i + 1..end.saturating_sub(1)).unwrap_or("");
            if token(body) && !is_key(b, end) {
                bail!("{name}: the string \"{body}\" would read back as a bare token");
            }
            i = end;
        } else if c.is_ascii_digit() {
            // a number, which may have an exponent such as `1e-8`
            while i < b.len() && matches!(b[i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
                i += 1;
            }
        } else if c == b'$' || c.is_ascii_alphabetic() || (c == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_alphabetic)) {
            let start = i;
            i += 1;
            while i < b.len() && !matches!(b[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                i += 1;
            }
            let tok = &t[start..i];
            if matches!(tok, "true" | "false" | "null") {
                continue;
            }
            if !token(tok) {
                bail!("{name}: unknown token `{tok}`");
            }
            out.push_str(&t[last..start]);
            out.push('"');
            out.push_str(tok);
            out.push('"');
            last = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&t[last..]);
    Ok(out)
}

/// Take the quotes off string values that are bare tokens.
fn unwrap(s: &str, token: fn(&str) -> bool) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut last) = (0, 0);
    while i < b.len() {
        if b[i] != b'"' {
            i += 1;
            continue;
        }
        let end = string_end(b, i);
        let body = &s[i + 1..end - 1];
        if !is_key(b, end) && token(body) {
            out.push_str(&s[last..i]);
            out.push_str(body);
            last = end;
        }
        i = end;
    }
    out.push_str(&s[last..]);
    out
}

fn text(d: Data) -> String {
    match d {
        Data::Text(s) => s,
        _ => unreachable!("json_encode returns text"),
    }
}

pub fn loose_decode(t: &str) -> Result<Data> {
    basic::json_decode(&wrap(t, "loose_json", loose_token)?)
}

pub fn loose_encode(v: &Value, prev: Option<&str>) -> Result<Data> {
    Ok(Data::Text(unwrap(&text(basic::json_encode(v, prev)?), loose_token)))
}

pub fn decode(t: &str) -> Result<Data> {
    basic::json_decode(&wrap(t, "odin_json", odin_token)?)
}

pub fn encode(v: &Value, prev: Option<&str>) -> Result<Data> {
    let s = unwrap(&text(basic::json_encode(v, prev)?), odin_token);
    let eol = if s.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(s.len() + 256);
    let mut lines = s.split(eol).peekable();
    while let Some(line) = lines.next() {
        let indent = &line[..line.len() - line.trim_start().len()];
        // `[]` / `{}` over two lines, closing at the opening line's indent
        let trimmed = line.trim_end_matches(',');
        let open = trimmed.strip_suffix("[]").or_else(|| trimmed.strip_suffix("{}"));
        match open {
            Some(open) if !open.ends_with('"') => {
                out.push_str(&trimmed[..open.len() + 1]);
                out.push_str(eol);
                out.push_str(indent);
                out.push_str(&trimmed[open.len() + 1..]);
                out.push_str(&line[trimmed.len()..]);
            }
            _ => out.push_str(line),
        }
        if lines.peek().is_some() {
            out.push_str(eol);
        }
    }
    Ok(Data::Text(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odin_roundtrip() {
        let t = "{\r\n    \"$id\": 0,\r\n    \"$type\": \"0|Save, Assembly-CSharp\",\r\n    \"comparer\": $iref:8,\r\n    \"list\": [\r\n        $iref:3,\r\n        1.5\r\n    ],\r\n    \"$rcontent\": [\r\n    ],\r\n    \"o\": {\r\n    },\r\n    \"s\": \"a []\"\r\n}";
        let Data::Value(v) = decode(t).unwrap() else { panic!() };
        assert_eq!(v["comparer"], "$iref:8");
        assert_eq!(v["list"][0], "$iref:3");
        let Data::Text(back) = encode(&v, Some(t)).unwrap() else { panic!() };
        assert_eq!(back, t);
        assert!(decode("{\"a\": \"$iref:1\"}").is_err());
        assert!(decode("{\"a\": $what}").is_err());
    }

    #[test]
    fn loose_roundtrip() {
        let t = r#"{"a":Infinity,"b":[NaN,-Infinity,1,true,null,-2.5e-8],"c":"x","Infinity":-1.5}"#;
        let Data::Value(v) = loose_decode(t).unwrap() else { panic!() };
        assert_eq!(v["a"], "Infinity");
        assert_eq!(v["b"][1], "-Infinity");
        let Data::Text(back) = loose_encode(&v, Some(t)).unwrap() else { panic!() };
        assert_eq!(back, t);
        assert!(loose_decode(r#"{"a":"NaN"}"#).is_err());
        assert!(loose_decode(r#"{"a":Inf}"#).is_err());
    }
}
