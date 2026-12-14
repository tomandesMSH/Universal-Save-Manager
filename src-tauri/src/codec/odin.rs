//! Odin Serializer JSON (text -> json), as Unity games using Sirenix Odin
//! write it. It is JSON except for bare reference tokens such as
//! `$iref:8`; those become the strings `"$iref:8"` and go back bare on
//! encode. Empty arrays and objects are written over two lines as Odin
//! does, and the indent and line endings follow the original file.

use anyhow::{bail, Result};

use super::{basic, Data};
use serde_json::Value;

const REFS: [&str; 4] = ["$iref:", "$eref:", "$guidref:", "$strref:"];

fn is_ref(s: &str) -> bool {
    REFS.iter().any(|r| s.starts_with(r)) && !s.contains(['"', '\\'])
}

pub fn decode(t: &str) -> Result<Data> {
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len() + 64);
    let mut i = 0;
    let mut last = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let start = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                let body = t.get(start + 1..i.saturating_sub(1)).unwrap_or("");
                if is_ref(body) {
                    bail!("odin_json: the string \"{body}\" would read back as a reference");
                }
            }
            b'$' => {
                let start = i;
                while i < b.len() && !matches!(b[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                    i += 1;
                }
                let tok = &t[start..i];
                if !is_ref(tok) {
                    bail!("odin_json: unknown token `{tok}`");
                }
                out.push_str(&t[last..start]);
                out.push('"');
                out.push_str(tok);
                out.push('"');
                last = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&t[last..]);
    basic::json_decode(&out)
}

pub fn encode(v: &Value, prev: Option<&str>) -> Result<Data> {
    let Data::Text(s) = basic::json_encode(v, prev)? else { unreachable!() };
    let eol = if s.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(s.len() + 256);
    let mut lines = s.split(eol).peekable();
    while let Some(line) = lines.next() {
        let indent = &line[..line.len() - line.trim_start().len()];
        let mut l = line.to_string();
        // a value that is a whole reference string goes back bare
        for r in REFS {
            let q = format!("\"{r}");
            if let Some(at) = l.find(&format!(": {q}")).map(|a| a + 2).or_else(|| l.trim_start().starts_with(&q).then_some(indent.len())) {
                let rest = &l[at + 1..];
                if let Some(end) = rest.find('"') {
                    let tok = &rest[..end];
                    if is_ref(tok) {
                        l = format!("{}{}{}", &l[..at], tok, &rest[end + 1..]);
                    }
                }
            }
        }
        // `[]` / `{}` over two lines, closing at the opening line's indent
        let trimmed = l.trim_end_matches(',');
        if let Some(open) = trimmed.strip_suffix("[]").or_else(|| trimmed.strip_suffix("{}")) {
            if !open.ends_with('"') {
                let close = &trimmed[open.len() + 1..];
                let comma = &l[trimmed.len()..];
                out.push_str(&trimmed[..open.len() + 1]);
                out.push_str(eol);
                out.push_str(indent);
                out.push_str(close);
                out.push_str(comma);
                if lines.peek().is_some() {
                    out.push_str(eol);
                }
                continue;
            }
        }
        out.push_str(&l);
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
    fn roundtrip() {
        let t = "{\r\n    \"$id\": 0,\r\n    \"$type\": \"0|Save, Assembly-CSharp\",\r\n    \"comparer\": $iref:8,\r\n    \"list\": [\r\n        $iref:3,\r\n        1.5\r\n    ],\r\n    \"$rcontent\": [\r\n    ],\r\n    \"o\": {\r\n    },\r\n    \"s\": \"a []\"\r\n}";
        let Data::Value(v) = decode(t).unwrap() else { panic!() };
        assert_eq!(v["comparer"], "$iref:8");
        assert_eq!(v["list"][0], "$iref:3");
        let Data::Text(back) = encode(&v, Some(t)).unwrap() else { panic!() };
        assert_eq!(back, t);
        assert!(decode("{\"a\": \"$iref:1\"}").is_err());
        assert!(decode("{\"a\": $what}").is_err());
    }
}
