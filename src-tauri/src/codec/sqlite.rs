//! SQLite saves with key/value tables (bytes -> json). Every table with two
//! columns, the first being its primary key, becomes a JSON object of
//! key -> value; other tables are left out and never touched. Blobs are
//! written `{"blob": "<base64>"}`.
//!
//! Writing opens the original file in memory and changes only the rows
//! whose value differs, adds new keys and deletes removed ones, so a save
//! with no edits comes back byte for byte.

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rusqlite::types::Value as Sql;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

struct Table {
    name: String,
    key: String,
    value: String,
    integer_key: bool,
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn open(b: &[u8], read_only: bool) -> Result<Connection> {
    if !b.starts_with(b"SQLite format 3\0") {
        bail!("sqlite_kv: not an SQLite database");
    }
    if b.len() > 100 && (b[18] == 2 || b[19] == 2) {
        bail!("sqlite_kv: the database is in WAL mode; close the game so it writes everything back first");
    }
    let mut c = Connection::open_in_memory()?;
    c.deserialize_read_exact("main", b, b.len(), read_only).context("sqlite_kv: can't open the database")?;
    Ok(c)
}

fn tables(c: &Connection) -> Result<Vec<Table>> {
    let mut st = c.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
    let names: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut out = vec![];
    for name in names {
        let mut info = c.prepare(&format!("PRAGMA table_info({})", quote(&name)))?;
        let cols: Vec<(String, String, i64)> =
            info.query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(5)?)))?.collect::<rusqlite::Result<_>>()?;
        if cols.len() == 2 && cols[0].2 == 1 && cols[1].2 == 0 {
            out.push(Table {
                name,
                key: cols[0].0.clone(),
                value: cols[1].0.clone(),
                integer_key: cols[0].1.eq_ignore_ascii_case("INTEGER"),
            });
        }
    }
    Ok(out)
}

fn to_json(v: Sql) -> Result<Value> {
    Ok(match v {
        Sql::Null => Value::Null,
        Sql::Integer(n) => json!(n),
        Sql::Real(f) => {
            if !f.is_finite() {
                bail!("sqlite_kv: NaN or infinity can't be shown as JSON");
            }
            serde_json::from_str(&format!("{f:?}"))?
        }
        Sql::Text(s) => Value::String(s),
        Sql::Blob(b) => json!({ "blob": STANDARD.encode(b) }),
    })
}

fn to_sql(v: &Value, what: &str) -> Result<Sql> {
    Ok(match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(*b as i64),
        Value::Number(n) => {
            let text = n.to_string();
            if let Ok(i) = text.parse::<i64>() {
                Sql::Integer(i)
            } else {
                Sql::Real(text.parse().with_context(|| format!("sqlite_kv: {what} is not a number SQLite can hold"))?)
            }
        }
        Value::String(s) => Sql::Text(s.clone()),
        Value::Object(o) if o.len() == 1 && o.get("blob").is_some_and(Value::is_string) => Sql::Blob(
            STANDARD
                .decode(o["blob"].as_str().unwrap())
                .map_err(|_| anyhow!("sqlite_kv: {what} has a blob that isn't base64"))?,
        ),
        _ => bail!("sqlite_kv: {what} must be a number, text, null or {{\"blob\": base64}}"),
    })
}

fn rows(c: &Connection, t: &Table) -> Result<Vec<(Sql, Value)>> {
    let mut st = c.prepare(&format!("SELECT {}, {} FROM {} ORDER BY 1", quote(&t.key), quote(&t.value), quote(&t.name)))?;
    let raw: Vec<(Sql, Sql)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    raw.into_iter().map(|(k, v)| Ok((k, to_json(v)?))).collect()
}

fn key_text(k: &Sql) -> Result<String> {
    Ok(match k {
        Sql::Integer(n) => n.to_string(),
        Sql::Text(s) => s.clone(),
        Sql::Real(f) => format!("{f:?}"),
        _ => bail!("sqlite_kv: a key is null or a blob"),
    })
}

pub fn decode(b: &[u8]) -> Result<Value> {
    let c = open(b, true)?;
    let mut out = Map::new();
    for t in tables(&c)? {
        let mut m = Map::new();
        for (k, v) in rows(&c, &t)? {
            let k = key_text(&k)?;
            if m.insert(k.clone(), v).is_some() {
                bail!("sqlite_kv: table `{}` has the key `{k}` twice", t.name);
            }
        }
        out.insert(t.name, Value::Object(m));
    }
    Ok(Value::Object(out))
}

pub fn encode(v: &Value, prev: Option<&[u8]>) -> Result<Vec<u8>> {
    let prev = prev.context("sqlite_kv: can only change an existing database")?;
    let want = v.as_object().context("sqlite_kv: needs an object of tables")?;
    let c = open(prev, false)?;
    let known = tables(&c)?;
    for name in want.keys() {
        if !known.iter().any(|t| &t.name == name) {
            bail!("sqlite_kv: there is no key/value table `{name}`");
        }
    }
    let tx = c.unchecked_transaction()?;
    for t in &known {
        let Some(new) = want.get(&t.name) else { continue };
        let new = new.as_object().with_context(|| format!("sqlite_kv: `{}` must be an object", t.name))?;
        let mut old = Map::new();
        let mut old_keys = std::collections::HashMap::new();
        for (k, v) in rows(&c, t)? {
            let text = key_text(&k)?;
            old_keys.insert(text.clone(), k);
            old.insert(text, v);
        }
        for (k, val) in new {
            if old.get(k) == Some(val) {
                continue;
            }
            let what = format!("`{}.{k}`", t.name);
            let key = match old_keys.get(k) {
                Some(existing) => existing.clone(),
                None if t.integer_key => Sql::Integer(k.parse().with_context(|| format!("sqlite_kv: {what}: keys of `{}` are whole numbers", t.name))?),
                None => Sql::Text(k.clone()),
            };
            tx.execute(
                &format!("INSERT OR REPLACE INTO {} ({}, {}) VALUES (?1, ?2)", quote(&t.name), quote(&t.key), quote(&t.value)),
                rusqlite::params![key, to_sql(val, &what)?],
            )
            .with_context(|| format!("sqlite_kv: can't write {what}"))?;
        }
        for (k, key) in &old_keys {
            if !new.contains_key(k) {
                tx.execute(&format!("DELETE FROM {} WHERE {} = ?1", quote(&t.name), quote(&t.key)), [key])?;
            }
        }
    }
    tx.commit()?;
    Ok(c.serialize("main")?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE properties (key TEXT PRIMARY KEY, data ANY) STRICT;
             CREATE TABLE cats (key INTEGER PRIMARY KEY, data BLOB) STRICT;
             CREATE TABLE other (a, b, c);
             INSERT INTO properties VALUES ('house_gold', 130), ('timer', 6270712.0), ('name', 'Steven');
             INSERT INTO cats VALUES (1, x'0102ff');
             INSERT INTO other VALUES (1, 2, 3);",
        )
        .unwrap();
        c.serialize("main").unwrap().to_vec()
    }

    #[test]
    fn roundtrip_and_edit() {
        let b = sample();
        let v = decode(&b).unwrap();
        assert_eq!(v["properties"]["house_gold"], json!(130));
        assert_eq!(v["properties"]["timer"].to_string(), "6270712.0");
        assert_eq!(v["cats"]["1"], json!({"blob": "AQL/"}));
        assert!(v.get("other").is_none());
        assert_eq!(encode(&v, Some(&b)).unwrap(), b);

        let mut e = v.clone();
        e["properties"]["house_gold"] = json!(9999);
        e["properties"]["new_flag"] = json!(1);
        e["properties"].as_object_mut().unwrap().remove("name");
        e["cats"]["2"] = json!({"blob": "AA=="});
        let back = decode(&encode(&e, Some(&b)).unwrap()).unwrap();
        assert_eq!(back, e);

        let mut bad = v.clone();
        bad["nope"] = json!({});
        assert!(encode(&bad, Some(&b)).is_err());
        let mut bad = v.clone();
        bad["cats"]["x"] = json!(1);
        assert!(encode(&bad, Some(&b)).is_err());
        assert!(decode(b"not a database").is_err());
    }
}
