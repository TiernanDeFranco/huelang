//! List optional developer commands in a source checkout.
use std::{fs, io, path::Path};

fn main() -> io::Result<()> {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut names = Vec::new();
    for entry in fs::read_dir(crate_dir.join("src/bin"))? {
        let entry = entry?;
        let path = entry.path();
        let name = if path.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            path.file_stem()
        } else if path.is_dir() && path.join("main.rs").is_file() {
            path.file_name()
        } else {
            None
        };
        if let Some(name) = name
            .and_then(|name| name.to_str())
            .filter(|name| *name != "hue-tools")
        {
            names.push(name.to_owned());
        }
    }
    names.sort_unstable();
    println!("Hue repository developer tools (separate from the compiler):");
    for name in names {
        println!("  {name}");
    }
    println!("\nUsage: cargo run --manifest-path tools/Cargo.toml --bin TOOL -- --help");
    Ok(())
}
