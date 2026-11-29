//! Print a save decoded as pretty JSON: `cargo run --example dump -- <plugin.toml> <save id> <file>`
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let game = usm_lib::plugin::parse(&a[0], &std::fs::read_to_string(&a[0]).unwrap()).unwrap();
    let (_, pipe) = game.save(&a[1]).unwrap();
    let pipe = pipe.for_file(std::path::Path::new(&a[2]));
    match pipe.decode(&std::fs::read(&a[2]).unwrap()).unwrap().data {
        usm_lib::codec::Data::Value(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
        usm_lib::codec::Data::Text(t) => println!("{t}"),
        usm_lib::codec::Data::Bytes(b) => println!("{} bytes", b.len()),
    }
}
