use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Source(PathBuf);

impl Source {
    fn new(text: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let time = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!(
            "hue-reference-lint-{}-{id}-{time}.hue",
            std::process::id()
        ));
        fs::write(&path, text).unwrap();
        Self(path)
    }

    fn lint(&self, args: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("lint")
            .arg(&self.0)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        let json: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
        assert!(output.status.success(), "{json:#}");
        json
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn recommends_references_for_both_permissions_and_rechecks_safe_fixes() {
    let source = Source::new(
        r"
fn main() -> i32 {
    let value = 7;
    let readonly = ^value;
    let mut destination = 0;
    let writable = ^mut destination;
    *writable = *readonly;
    *writable
}
",
    );
    let result = source.lint(&[]);
    let warnings = result["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2, "{result:#}");
    for (warning, ty) in warnings.iter().zip(["`&i32`", "`&mut i32`"]) {
        assert_eq!(warning["code"], "HUE-L006");
        assert_eq!(warning["fix"]["replace_with"], "&");
        assert!(
            warning["known"][0]
                .as_str()
                .unwrap()
                .contains("initialized typed local")
        );
        assert!(warning["help"][0].as_str().unwrap().contains(ty));
    }
    let fixed = source.lint(&["--fix"]);
    assert_eq!(fixed["fixed"], 2, "{fixed:#}");
    assert!(fixed["warnings"].as_array().unwrap().is_empty());
    let edited = fs::read_to_string(&source.0).unwrap();
    assert!(edited.contains("let readonly = &value;"));
    assert!(edited.contains("let writable = &mut destination;"));
}

#[test]
fn keeps_addresses_used_for_nullness_escape_or_uninitialized_storage() {
    let source = Source::new(
        r"
fn nullness() -> bool {
    let value = 7;
    let pointer = ^value;
    pointer.is_null()
}

fn address() -> ^i32 {
    let value = 7;
    let pointer = ^value;
    ^*pointer
}

fn delayed() -> i32 {
    let mut value: i32;
    let pointer = ^mut value;
    value = 7;
    *pointer
}

fn copy() -> i32 {
    let value = 7;
    let pointer = ^value;
    let copied = pointer;
    *copied
}
",
    );
    let result = source.lint(&[]);
    assert!(
        result["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|warning| warning["code"] != "HUE-L006"),
        "{result:#}"
    );
}

#[test]
fn reference_conversions_and_type_annotations_get_manual_suggestions() {
    let source = Source::new(
        r"
fn main() -> i32 {
    let value = 7;
    let annotated: ^i32 = ^value;
    let converted = ^value;
    let reference = converted.as_ref();
    if *annotated == 7 { *reference } else { 0 }
}
",
    );
    let result = source.lint(&["--fix"]);
    let warnings: Vec<_> = result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|warning| warning["code"] == "HUE-L006")
        .collect();
    assert_eq!(warnings.len(), 2, "{result:#}");
    assert_eq!(result["fixed"], 0);
    assert!(warnings.iter().all(|warning| warning.get("fix").is_none()));
    assert!(
        warnings[1]["help"][1]
            .as_str()
            .unwrap()
            .contains("reborrow")
    );
}

#[test]
fn recommends_a_private_read_interface_with_proven_direct_callers() {
    let source = Source::new(
        r"
struct Player { hp: i32, }
fn inspect(player: ^Player) -> i32
    req: [Readable(player, 1), Initialized(player, 1)]
{
    let reference = player.as_ref();
    (*reference).hp
}

export fn public_read(player: ^Player) -> i32 req: [Readable(player, 1)] {
    (*player).hp
}

fn observes_address(player: ^Player) -> bool req: [Readable(player, 1)] {
    player.is_null()
}

fn callable(player: ^Player) -> i32 req: [Readable(player, 1)] {
    (*player).hp
}

fn main() -> i32 {
    let player = Player { hp: 7 };
    let callback: fn(^Player) -> i32 = callable;
    callable(^player);
    let first = inspect(^player);
    if observes_address(^player) { first } else { public_read(^player) }
}
",
    );
    let result = source.lint(&[]);
    let warnings: Vec<_> = result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|warning| warning["code"] == "HUE-L007")
        .collect();
    assert_eq!(warnings.len(), 1, "{result:#}");
    assert!(
        warnings[0]["known"][0]
            .as_str()
            .unwrap()
            .contains("Verified 1 direct call")
    );
    assert!(
        warnings[0]["help"][0]
            .as_str()
            .unwrap()
            .contains("player: &Player")
    );
    assert!(warnings[0].get("fix").is_none());
}
