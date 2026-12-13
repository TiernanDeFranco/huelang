use hue::{Check, Session, Settings, native};
use std::path::Path;

fn check(source: &str) -> Check {
    let entry =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pass/native_cranelift_scalar.hue");
    Session::one_shot().check_edited_entry(
        &entry,
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn pass(source: &str) {
    let result = check(source);
    assert!(
        result.diagnostics.is_empty(),
        "{source}\n{:#?}",
        result.diagnostics
    );
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&result, false, false).is_ok());
}

fn fail(source: &str, code: &str) {
    let result = check(source);
    assert!(
        result.diagnostics.iter().any(|d| d.code == code),
        "{source}\n{:#?}",
        result.diagnostics
    );
    assert!(native::emit(&result).is_err());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&result, false, false).is_err());
}

#[test]
fn text_literals_and_checked_byte_views() {
    pass(
        r#"
fn keep(text: string) -> string { text }
fn from_bytes(bytes: &[u8]) -> Option<string> { bytes.to_string() }
fn main() -> i32 {
    let literal: string = "é\0🐾";
    let empty = "";
    #assert[literal.len() == 7];
    #assert[empty.len() == 0];
    let bytes = literal.bytes();
    #assert[bytes[2] == 0];
    let data: [u8; 2] = [195, 169];
    let text = from_bytes(&data) ?? "";
    let kept = keep(text);
    if kept.len() != 2 { return 1; }
    if kept.bytes()[0] != 195 { return 2; }
    0
}
"#,
    );

    let invalid = r#"
fn main() -> i32 {
    let bytes: [u8; 3] = [237, 160, 128];
    let text = bytes[0..3].to_string();
    #assert[text == None];
    0
}
"#;
    pass(invalid);
    fail(
        &invalid.replace("#assert[text == None];", "let view = text.inner();"),
        "HUE-M006",
    );
}

#[test]
fn views_allow_disjoint_and_sequential_writes() {
    let disjoint = r#"
fn main() -> i32 {
    let mut data: [u8; 2] = [65, 66];
    let text = data[0..1].to_string() ?? "";
    let bytes = text.bytes();
    data[1] = 255;
    #assert[bytes[0] == 65];
    0
}
"#;
    pass(disjoint);
    fail(
        &disjoint.replace("data[1] = 255", "data[0] = 255"),
        "HUE-M003",
    );

    pass(
        r#"
fn main() -> i32 {
    let mut data: [u8; 2] = [65, 66];
    let first = data[0..1].to_string() ?? "";
    #assert[first.len() == 1];
    data[0] = 67;
    let second = data[0..1].to_string() ?? "";
    let bytes = second.bytes();
    #assert[bytes[0] == 67];
    0
}
"#,
    );
}

#[test]
fn returned_views_follow_caller_backing() {
    let nested = r#"
struct Input { bytes: [u8; 2], marker: u8 }
fn view(input: &Input) -> string { input.bytes[0..2].to_string() ?? "" }
fn main() -> i32 {
    let mut input = Input { bytes: [65, 66], marker: 0 };
    let text = view(&input);
    input.marker = 42;
    if text.len() != 2 { return 1; }
    if text.bytes()[1] != 66 { return 2; }
    0
}
"#;
    pass(nested);
    fail(
        &nested.replace("input.marker = 42", "input.bytes[1] = 255"),
        "HUE-M003",
    );

    fail(
        r#"
fn leak() -> string {
    let local: [u8; 1] = [65];
    local[0..1].to_string() ?? ""
}
fn main() -> i32 { 0 }
"#,
        "HUE-M004",
    );

    fail(
        r#"
fn main() -> i32 {
    let mut text = "";
    if true {
        let local: [u8; 1] = [65];
        text = local[0..1].to_string() ?? "";
    }
    if text.len() == 1 { return 0; }
    1
}
"#,
        "HUE-M003",
    );
}

#[test]
fn overlapping_call_writes_and_released_backing_are_rejected() {
    let call = r#"
fn write_and_read(text: string, data: &mut [u8; 1]) -> usize {
    data[0] = 255;
    text.len()
}
fn main() -> i32 {
    let mut text_bytes: [u8; 1] = [65];
    let mut output: [u8; 1] = [0];
    let text = text_bytes[0..1].to_string() ?? "";
    if write_and_read(text, &mut output) == 1 { return 0; }
    1
}
"#;
    pass(call);
    fail(&call.replace("&mut output", "&mut text_bytes"), "HUE-M090");

    fail(
        r#"
@fn main() -> i32 {
    let bytes: [u8; 1] = [65];
    let made = try_alloc@(bytes);
    if made == None { return 0; }
    let owner = made.inner();
    let text = (*owner)[0..1].to_string() ?? "";
    ~owner;
    if text.len() == 1 { return 0; }
    1
}
"#,
        "HUE-M003",
    );
}

#[test]
fn callee_writes_respect_proved_disjoint_backing() {
    let disjoint = r#"
fn check(src: &[u8], dst: &mut [u8]) -> string
    req: [Disjoint(src, src.len(), dst, dst.len())] {
    let text = src.to_string() ?? "";
    if dst.len() > 0 { dst[0] = 255; }
    text
}
fn main() -> i32 {
    let mut data: [u8; 2] = [65, 66];
    let text = check(data[0..1], data[1..2]);
    if text.len() == 1 { return 0; }
    1
}
"#;
    pass(disjoint);
    fail(&disjoint.replace("data[1..2]", "data[0..1]"), "HUE-M009");
    fail(
        &disjoint.replace("    req: [Disjoint(src, src.len(), dst, dst.len())] {", "{"),
        "HUE-M090",
    );

    fail(
        r#"
fn rewrite(bytes: &mut [u8; 1]) -> i32 {
    bytes[0] = 255;
    0
}
fn inspect(text: string, tag: i32) -> i32 {
    if text.len() == 1 { return tag; }
    1
}
fn main() -> i32 {
    let mut data: [u8; 1] = [65];
    let text = data[0..1].to_string() ?? "";
    inspect(text, rewrite(&mut data))
}
"#,
        "HUE-M003",
    );
}

#[test]
fn static_bytes_are_live_but_not_necessarily_disjoint() {
    fail(
        r#"fn main() -> i32 {
        let x = "a".bytes();
        #assert[Disjoint(x, 1, x, 1)];
        0
    }"#,
        "HUE-M009",
    );
    fail(
        r#"fn choose(b: bool, x: string) -> string {
        if b { return "a"; }
        x
    }
    fn main() -> i32 {
        let x = "a".bytes();
        let bytes: [u8; 1] = [65];
        let y = choose(true, bytes[0..1].to_string() ?? "").bytes();
        #assert[Disjoint(x, 1, y, 1)];
        0
    }"#,
        "HUE-M009",
    );
    fail(
        "fn forge(raw: &[u8]) -> string { raw } fn main() -> i32 { 0 }",
        "HUE-T004",
    );
}

#[test]
fn cached_return_summary_tracks_the_selected_argument() {
    let entry =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pass/native_cranelift_scalar.hue");
    let source = r#"
fn pick(a: string, b: string) -> string { a }
fn main() -> i32 {
    let a: [u8; 1] = [65];
    let mut b: [u8; 1] = [66];
    let text = pick(a[0..1].to_string() ?? "", b[0..1].to_string() ?? "");
    b[0] = 255;
    if text.len() == 1 { return 0; }
    1
}"#;
    let changed = source.replace("{ a }", "{ b }");
    let mut session = Session::default();
    for (program, stale) in [(source, false), (changed.as_str(), true), (source, false)] {
        let warm = session.check_edited_entry(
            &entry,
            Settings::default(),
            &Default::default(),
            program.to_owned(),
        );
        for result in [warm, check(program)] {
            assert_eq!(
                result.diagnostics.is_empty(),
                !stale,
                "{:#?}",
                result.diagnostics
            );
            if stale {
                assert!(result.diagnostics.iter().any(|d| d.code == "HUE-M003"));
            }
        }
    }
}

#[test]
fn returned_subwindows_compose_with_the_callers_offset() {
    let source = r#"
fn middle(input: &[u8]) -> string {
    if input.len() < 3 { return ""; }
    input[1..3].to_string() ?? ""
}
fn forward(input: &[u8]) -> string { middle(input) }
fn main() -> i32 {
    let mut bytes: [u8; 5] = [65, 66, 67, 68, 69];
    let text = forward(bytes[1..5]);
    bytes[1] = 255;
    bytes[4] = 255;
    if text.len() != 2 { return 1; }
    if text.bytes()[1] != 68 { return 2; }
    0
}
"#;
    pass(source);
    for index in [2, 3] {
        fail(
            &source.replace("bytes[1] = 255", &format!("bytes[{index}] = 255")),
            "HUE-M003",
        );
    }
}

#[test]
fn moving_a_noncopy_parent_ends_the_child_view() {
    let source = r#"
#inline_string[tiny]
struct Tiny { bytes: [u8; 7], used: usize }
struct Row { name: Tiny, token: @i32 }
@fn main() -> i32 {
    let made = tiny_from("a");
    let token = try_alloc@(1);
    if token == None || made == None { return 0; }
    let row = Row { name: made.inner(), token: token.inner() };
    let text = row.name.as_string();
    if text.len() != 1 { return 1; }
    let moved = row;
    0
}
"#;
    // A record containing a separate @i32 is verifier-only in Hue. The
    // native inline_capacity example covers a nested Copy row on both ABIs.
    let live = check(source);
    assert!(live.diagnostics.is_empty(), "{:#?}", live.diagnostics);
    fail(
        &source.replace(
            "let moved = row;",
            "let moved = row; if text.len() != 1 { return 1; }",
        ),
        "HUE-M003",
    );
    fail(
        "use std::string::inline::InlineString32; fn leak(x: InlineString32) -> string { x.as_string() } fn main() -> i32 { 0 }",
        "HUE-M004",
    );
}
