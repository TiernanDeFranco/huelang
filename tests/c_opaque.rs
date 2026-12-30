use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

const HEADER: &str = include_str!("../examples/c_opaque_handles/widget.h");
const C_SOURCE: &str = include_str!("../examples/c_opaque_handles/widget.c");
const EXAMPLE: &str = include_str!("../examples/c_opaque_handles/main.hue");

const INTERFACE: &str = r#"
use C "widget.h";

trusted ffi @fn widget_create(value: i32) -> ^mut Widget
    effects: [Alloc, Acquire(widget_close)];
trusted ffi @fn widget_clone(widget: ^Widget) -> ^mut Widget
    effects: [Alloc, Acquire(widget_close), BorrowHandle(widget, widget_close)];
trusted ffi fn widget_read(widget: ^Widget) -> i32
    effects: [BorrowHandle(widget, widget_close)];
trusted ffi fn widget_equal(left: ^Widget, right: ^Widget) -> i32
    effects: [BorrowHandle(left, widget_close), BorrowHandle(right, widget_close)];
trusted ffi fn widget_close(widget: ^mut Widget)
    effects: [Release(widget)];
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = env::temp_dir().join(format!(
            "hue-c-opaque-{}-{timestamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.write("widget.h", HEADER);
        fixture.write("widget.c", C_SOURCE);
        fixture
    }

    fn write(&self, path: &str, source: &str) {
        fs::write(self.0.join(path), source).unwrap();
    }

    fn run(&self, cli: &Path, args: &[&str]) -> (Output, Value) {
        let output = Command::new(cli)
            .current_dir(&self.0)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{error}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, report)
    }

    fn check(&self, cli: &Path) -> (Output, Value) {
        self.run(cli, &["verify", "main.hue", "--clean"])
    }

    fn rejected(&self, cli: &Path, source: &str, code: &str) -> Value {
        self.write("main.hue", source);
        let (status, report) = self.check(cli);
        assert_eq!(status.status.code(), Some(1), "{source}\n{report:#}");
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|diagnostic| diagnostic["code"] == code)
            .unwrap_or_else(|| panic!("expected {code}\n{source}\n{report:#}"))
            .clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn native_cli() -> PathBuf {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => path.into(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe"),
    };
    fs::canonicalize(cli).unwrap()
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn opaque_header_handles_run_in_both_native_backends() {
    let cli = native_cli();
    let fixture = Fixture::new();
    fixture.write("main.hue", EXAMPLE);

    let (status, report) = fixture.check(&cli);
    assert!(status.status.success(), "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL", "{report:#}");
    let bindings = report["c_bindings"].as_array().unwrap();
    for (symbol, pointer) in [
        ("widget_create", "^mut Widget"),
        ("widget_clone", "^mut Widget"),
        ("widget_read", "^Widget"),
        ("widget_equal", "^Widget"),
        ("widget_close", "^mut Widget"),
    ] {
        assert!(
            bindings.iter().any(|binding| binding["name"] == symbol
                && binding["declaration"]
                    .as_str()
                    .is_some_and(|decl| decl.contains(pointer))),
            "{bindings:#?}"
        );
    }
    assert!(
        report["c_header_diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let output = format!("{backend}-{}.exe", if release { "release" } else { "dev" });
            let mut args = vec![
                "build",
                "main.hue",
                "--clean",
                "--out",
                &output,
                "--backend",
                backend,
            ];
            if release {
                args.push("--release");
            }
            let (status, report) = fixture.run(&cli, &args);
            assert!(
                status.status.success(),
                "{backend} release={release}\n{report:#}"
            );
            assert_eq!(
                Command::new(fixture.0.join(output))
                    .current_dir(&fixture.0)
                    .status()
                    .unwrap()
                    .code(),
                Some(0),
                "{backend} release={release}"
            );
        }
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang"]
fn checker_rejects_opaque_access_before_native_lowering() {
    let cli = native_cli();
    let fixture = Fixture::new();
    let acquire = "let w = widget_create@(42);";
    let guard = "if w.is_null() { return; }";

    for (body, code) in [
        (format!("{acquire} widget_read(w);"), "HUE-F014"),
        (format!("{acquire} widget_clone@(w);"), "HUE-F014"),
        (format!("{acquire} {guard} widget_read(w);"), "HUE-F015"),
        (
            format!("{acquire} {guard} let alias = w; widget_close(w); widget_read(alias);"),
            "HUE-F014",
        ),
        (
            format!("{acquire} {guard} let alias = w; widget_close(w); widget_close(alias);"),
            "HUE-F014",
        ),
        (
            format!("{acquire} {guard} let exposed = *w; widget_close(w);"),
            "HUE-F016",
        ),
        (
            format!("{acquire} {guard} let exposed = w.as_ref(); widget_close(w);"),
            "HUE-F016",
        ),
    ] {
        fixture.rejected(&cli, &format!("{INTERFACE}\n@fn main() {{ {body} }}"), code);
    }

    let alternate = "trusted ffi fn close_other(w: ^mut Widget) effects: [Release(w)];";
    let diagnostic = fixture.rejected(
        &cli,
        &format!("{INTERFACE}\n{alternate}\n@fn main() {{ {acquire} {guard} close_other(w); }}"),
        "HUE-F014",
    );
    assert!(
        diagnostic
            .to_string()
            .contains("different closing function"),
        "{diagnostic:#}"
    );

    let read_only = "trusted ffi fn close_read_only(w: ^Widget) effects: [Release(w)];";
    fixture.rejected(&cli, &format!("{INTERFACE}\n{read_only}"), "HUE-F013");

    let stale_second = format!(
        r#"{INTERFACE}
        @fn main() {{
            let first = widget_create@(42);
            if first.is_null() {{ return; }}
            let second = widget_create@(7);
            if second.is_null() {{ widget_close(first); return; }}
            let alias = second;
            widget_close(second);
            widget_equal(first, alias);
            widget_close(first);
        }}
        "#
    );
    let diagnostic = fixture.rejected(&cli, &stale_second, "HUE-F014");
    assert!(
        diagnostic.to_string().contains("was used after release"),
        "{diagnostic:#}"
    );
    fixture.rejected(
        &cli,
        &INTERFACE.replace(", BorrowHandle(right, widget_close)", ""),
        "HUE-F013",
    );
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang"]
fn header_types_are_nominal_and_auto_bindings_do_not_supply_trust() {
    let cli = native_cli();
    let fixture = Fixture::new();
    fixture.write(
        "gadget.h",
        "struct Gadget;\nvoid gadget_close(struct Gadget *);\n",
    );
    fixture.rejected(
        &cli,
        r#"use C "widget.h";
           @fn main() { widget_create@(42); }
        "#,
        "HUE-F005",
    );

    let wrong_abi = INTERFACE
        .replace(
            "use C \"widget.h\";",
            "use C \"widget.h\";\nuse C \"gadget.h\";",
        )
        .replacen("-> ^mut Widget", "-> ^mut Gadget", 1);
    fixture.rejected(&cli, &wrong_abi, "HUE-F010");

    let wrong_protocol = format!(
        "{INTERFACE}\nuse C \"gadget.h\";\ntrusted ffi fn gadget_close(g: ^mut Gadget) effects: [Release(g)];"
    )
    .replacen("Acquire(widget_close)", "Acquire(gadget_close)", 1);
    fixture.rejected(&cli, &wrong_protocol, "HUE-F013");

    fixture.write(
        "widget.h",
        &HEADER.replace(
            "typedef struct Widget Widget;",
            "typedef struct Widget Widget;\ntypedef struct Widget WidgetAlias;",
        ),
    );
    fixture.write(
        "main.hue",
        &EXAMPLE.replace("-> ^mut Widget", "-> ^mut WidgetAlias"),
    );
    let (status, report) = fixture.check(&cli);
    assert!(status.status.success(), "{report:#}");
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang"]
fn same_struct_tag_in_two_defining_headers_keeps_distinct_identity() {
    let cli = native_cli();
    let fixture = Fixture::new();
    fixture.write(
        "other.h",
        "struct Widget;\nvoid other_close(struct Widget *);\n",
    );
    let interface = INTERFACE.replacen("Acquire(widget_close)", "Acquire(other::other_close)", 1);
    fixture.write(
        "other.hue",
        r#"
        use C "other.h";
        pkg trusted ffi fn other_close(w: ^mut Widget) effects: [Release(w)];
    "#,
    );
    fixture.rejected(&cli, &interface, "HUE-F013");

    let call = r#"
        @fn main() {
            let widget = widget_create@(42);
            if widget.is_null() { return; }
            other::other_close(widget);
        }
        "#;
    let diagnostic = fixture.rejected(&cli, &format!("{INTERFACE}\n{call}"), "HUE-F016");
    for header in ["widget.h", "other.h"] {
        assert!(
            diagnostic["related"]
                .as_array()
                .unwrap()
                .iter()
                .any(|label| {
                    label["location"]["path"]
                        .as_str()
                        .is_some_and(|path| path.ends_with(header))
                }),
            "{diagnostic:#}"
        );
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires packaged Windows Hue and native tools"]
fn win32_file_and_event_kinds_share_os_closer_but_not_protocol() {
    const EXAMPLE: &str = include_str!("../examples/win32_handle_kinds/main.hue");
    let cli = native_cli();
    let fixture = Fixture::new();
    fixture.write("sdk.h", include_str!("../examples/win32_handle_kinds/sdk.h"));
    fixture.write("sdk.c", include_str!("../examples/win32_handle_kinds/sdk.c"));
    fixture.write("sdk-reader.txt", include_str!("../examples/win32_handle_kinds/sdk-reader.txt"));
    assert!(!fixture.0.join("hue-sdk-confirmed-missing-file.txt").exists());
    fixture.write("main.hue",EXAMPLE);
    let (status, report) = fixture.check(&cli);
    assert!(status.status.success(), "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL");
    for (from,to,code) in [
        ("let signal=signal_event@(event);","let signal=signal_event@(file);","HUE-T004"),
        ("sdk_event_close(event);","sdk_event_close(file);","HUE-T004"),
        ("effects:[BorrowHandle(file,sdk_file_close)];","effects:[BorrowHandle(file,sdk_event_close)];","HUE-F013"),
        ("if event.is_null(){sdk_file_close(file);return 3;}","","HUE-F014"),
        ("sdk_event_close(event);","","HUE-F015"),
        ("sdk_event_close(event);","sdk_event_close(event); sdk_event_signal@(event);","HUE-F014"),
    ] {
        let wrong=EXAMPLE.replace(from,to);
        assert_ne!(wrong,EXAMPLE);
        fixture.write("main.hue",&wrong);
        let (status, report)=fixture.check(&cli);
        assert_eq!(status.status.code(),Some(1),"{to}: {report:#}");
        assert!(report["diagnostics"].as_array().unwrap().iter().any(|d| d["code"]==code),"{code}: {report:#}");
    }
    fixture.write("main.hue",EXAMPLE);
    for backend in ["c","cranelift"] {for release in [false,true]{
        let name=format!("win32-{backend}-{release}.exe");
        let mut args=vec!["build","main.hue","--clean","--out",&name,"--backend",backend];
        if release {args.push("--release");}
        let (status, report)=fixture.run(&cli,&args);
        assert!(status.status.success(),"{backend}/{release}: {report:#}");
        assert_eq!(Command::new(fixture.0.join(name)).current_dir(&fixture.0).status().unwrap().code(),Some(0),"{backend}/{release}");
        assert!(!fixture.0.join("hue-sdk-confirmed-missing-file.txt").exists());
    }}
}
