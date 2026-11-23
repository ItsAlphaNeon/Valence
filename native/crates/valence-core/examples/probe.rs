//! Prints what the tag reader sees in a file (debugging aid): `cargo run --example probe -- <file>...`
fn main() {
    for arg in std::env::args().skip(1) {
        match valence_core::tags::probe_file(std::path::Path::new(&arg), true) {
            Ok(p) => println!(
                "{arg}\n  types={:?}\n  format={}\n  picture={:?}\n  tags={}",
                p.tag_types,
                serde_json::to_string(&p.format).unwrap_or_default(),
                p.picture.as_ref().map(|a| (a.mime.clone(), a.data.len())),
                serde_json::to_string_pretty(&p.tags).unwrap_or_default()
            ),
            Err(e) => println!("{arg}: {e}"),
        }
    }
}
