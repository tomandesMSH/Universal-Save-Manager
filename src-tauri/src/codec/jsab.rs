//! Just Shapes & Beats save body, ported from Just-Shapes-and-Beats-save-editor.
//!
//! The body is JSON with every char shifted up by 0x7F, punctuation swapped
//! (`"`->`$`, `:`->`<`, `,`->`.`, `.`->`:`) and most consonants in keys and
//! strings rotated by 2 letters (so `false`/`true` read `hanse`/`vtue`).
//! Decimals are written without a leading zero (`0.5` -> `:5`, `0.0` -> `:`).
//! The length prefix in front of the body is the `dotnet_string` stage.

use super::Data;
use anyhow::{anyhow, Context, Result};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

const OFFSET: u32 = 0x7F;

fn is_vowel(c: char) -> bool {
    matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u')
}

/// A consonant is rotated only if neither neighbour two letters away is a
/// vowel, which keeps the mapping reversible. ASCII only: the Python editor
/// also rotated non-ASCII letters, which garbled them.
fn should_shift(c: char) -> bool {
    if !c.is_ascii_alphabetic() || is_vowel(c) {
        return false;
    }
    let l = c.to_ascii_lowercase() as u8 - b'a';
    let minus2 = ((l + 24) % 26 + b'a') as char;
    let plus2 = ((l + 2) % 26 + b'a') as char;
    !is_vowel(minus2) && !is_vowel(plus2)
}

fn shift(c: char, d: i32) -> char {
    if !should_shift(c) {
        return c;
    }
    let base = if c.is_ascii_uppercase() { b'A' } else { b'a' } as i32;
    ((c as i32 - base + d).rem_euclid(26) + base) as u8 as char
}

fn shift_str(s: &str, d: i32) -> String {
    s.chars().map(|c| shift(c, d)).collect()
}

fn map_value(v: Value, d: i32) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter().map(|(k, v)| (shift_str(&k, d), map_value(v, d))).collect::<Map<_, _>>(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(|v| map_value(v, d)).collect()),
        Value::String(s) => Value::String(shift_str(&s, d)),
        other => other,
    }
}

static HANSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bhanse\b").unwrap());
static VTUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bvtue\b").unwrap());

fn decode_body(body: &str) -> Result<String> {
    let s: Vec<char> = body
        .chars()
        .enumerate()
        .map(|(i, c)| {
            (c as u32)
                .checked_sub(OFFSET)
                .and_then(char::from_u32)
                .ok_or_else(|| anyhow!("char {i} ({c:?}) is not part of an obfuscated body"))
        })
        .collect::<Result<_>>()?;

    let mut out: Vec<char> = Vec::with_capacity(s.len() + 64);
    let mut in_str = false;
    for i in 0..s.len() {
        let c = s[i];
        if c == '$' {
            out.push('"');
            in_str = !in_str;
        } else if in_str {
            out.push(c);
        } else {
            match c {
                '<' => out.push(':'),
                '.' => out.push(','),
                ':' => {
                    let nxt = s.get(i + 1).copied();
                    let prev_digit = out.last().is_some_and(|p| p.is_ascii_digit());
                    let nxt_ends = matches!(nxt, Some('.' | '}' | ']' | '$'));
                    if prev_digit && (nxt_ends || nxt == Some(':')) {
                        // trailing colon after an integer (game artifact): drop it
                    } else if !prev_digit && nxt_ends {
                        out.extend(['0', '.', '0']);
                    } else if prev_digit {
                        out.push('.');
                    } else {
                        out.extend(['0', '.']);
                    }
                }
                _ => out.push(c),
            }
        }
    }
    let s: String = out.into_iter().collect();
    let s = HANSE.replace_all(&s, "false");
    Ok(VTUE.replace_all(&s, "true").into_owned())
}

fn encode_body(json: &str) -> Result<String> {
    let json = json.replace("false", "hanse").replace("true", "vtue");
    let c: Vec<char> = json.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(c.len());
    let mut in_str = false;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '"' {
            out.push('$');
            in_str = !in_str;
        } else if in_str {
            out.push(ch);
        } else {
            match ch {
                ':' => out.push('<'),
                ',' => out.push('.'),
                '.' => {
                    let n = out.len();
                    let leading_zero =
                        n >= 1 && out[n - 1] == '0' && (n < 2 || !out[n - 2].is_ascii_digit());
                    if leading_zero {
                        out.pop();
                    }
                    out.push(':');
                    if c.get(i + 1) == Some(&'0') && matches!(c.get(i + 2), Some(',' | '}' | ']')) {
                        i += 1; // `0.0` is written as a bare `:`
                    }
                }
                _ => out.push(ch),
            }
        }
        i += 1;
    }
    out.into_iter()
        .map(|ch| {
            char::from_u32(ch as u32 + OFFSET).ok_or_else(|| anyhow!("cannot encode char {ch:?}"))
        })
        .collect()
}

pub fn decode(text: &str) -> Result<Data> {
    let json = decode_body(text)?;
    let v: Value = serde_json::from_str(&json).context("decoded body is not valid JSON")?;
    Ok(Data::Value(map_value(v, -2)))
}

pub fn encode(v: &Value) -> Result<Data> {
    let compact = serde_json::to_string(&map_value(v.clone(), 2))?;
    Ok(Data::Text(encode_body(&compact)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_is_reversible() {
        for c in ('a'..='z').chain('A'..='Z') {
            assert_eq!(shift(shift(c, 2), -2), c, "{c}");
        }
        assert_eq!(shift_str("false", 2), "hanse");
        assert_eq!(shift_str("true", 2), "vtue");
    }

    #[test]
    fn body_roundtrip() {
        let v = serde_json::json!({
            "metaPlayerProfile": {"bp": 1200, "name": "Player"},
            "settings": {"musicVolume": 0.5, "sfx": 1.25, "zero": 0.0, "colorBlind": false, "on": true},
            "list": [1, 2, 3]
        });
        let Data::Text(enc) = encode(&v).unwrap() else { panic!() };
        let Data::Value(back) = decode(&enc).unwrap() else { panic!() };
        assert_eq!(serde_json::to_string(&back).unwrap(), serde_json::to_string(&v).unwrap());
    }
}
