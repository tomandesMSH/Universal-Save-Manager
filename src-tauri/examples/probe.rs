//! Round-trip check of real save files against a plugin manifest:
//! `cargo run --example probe -- <plugin.toml> <save id> <file>...`
use usm_lib::codec::Data;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let game = usm_lib::plugin::parse(&args[0], &std::fs::read_to_string(&args[0]).unwrap()).unwrap();
    let (save, pipe) = game.save(&args[1]).unwrap();
    for f in &args[2..] {
        let pipe = pipe.for_file(std::path::Path::new(f));
        let raw = std::fs::read(f).unwrap();
        let d = match pipe.decode(&raw) {
            Ok(d) => d,
            Err(e) => { println!("{f}: DECODE FAILED: {e:#}"); continue; }
        };
        let back = pipe.encode(d.data.clone(), Some(&d.inputs)).unwrap();
        let again = pipe.decode(&back).unwrap();
        let same = match (&again.data, &d.data) {
            (Data::Value(a), Data::Value(b)) => usm_lib::saves::same_value(a, b),
            (a, b) => a == b,
        };
        println!("{f}: {} bytes -> {} decoded, byte-identical={}, semantic-roundtrip={same}",
            raw.len(), d.data.kind(), back == raw);
        if back != raw {
            let diff = usm_lib::diff::bytes(&raw, &back);
            println!("  {} bytes differ, size {} -> {}", diff.changed_bytes, diff.old_size, diff.new_size);
            if let Some(r) = diff.ranges.first() {
                let ctx = |v: &[u8]| String::from_utf8_lossy(&v[r.offset.saturating_sub(50)..(r.offset + 50).min(v.len())]).into_owned();
                println!("  first at {}:
    old {:?}
    new {:?}", r.offset, ctx(&raw), ctx(&back));
            }
        }
        match &d.data {
            // no fields yet: show the decoded JSON to write them from
            Data::Value(v) if save.fields.is_empty() => {
                let s = serde_json::to_string_pretty(v).unwrap();
                println!("{}", s.chars().take(6000).collect::<String>());
            }
            Data::Value(v) => for fd in &save.fields {
                println!("  {} = {:?}", fd.label, usm_lib::saves::get_path(v, &fd.path).map(|x| x.to_string()));
            },
            Data::Text(t) if !save.fields.is_empty() => for fd in &save.fields {
                println!("  {} = {:?}", fd.label, usm_lib::saves::regex_span(fd, t).map(|r| &t[r]));
            },
            Data::Text(t) => println!("  text: {:?}", t.chars().take(120).collect::<String>()),
            Data::Bytes(_) => {}
        }
    }
}
