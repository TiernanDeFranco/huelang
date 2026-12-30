use hue::{Check, Session, Settings};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const PROTOCOL: &str = r"
    pub trait Bar { pub fn bar(&self) -> i32 ens: [result >= 0]; }
    pub fn inner<T: pkg::lib::Bar>(foo: &T) -> i32 { foo.bar() }
    pub fn outer<T: pkg::lib::Bar>(foo: &T) -> i32 { inner(foo) }
";
const MODEL: &str = "pub struct Foo { pub value: i32 }";
const ADAPTER_A: &str = r"
    use model::lib::Foo;
    use protocol::lib::Bar;
    pub impl Bar for Foo { fn bar(&self) -> i32 ens: [result == 7] { 7 } }
    pub fn own_default(foo: &Foo) -> i32 ens: [result == 7] { foo.bar() }
";
const ADAPTER_B: &str = r"
    use model::lib::Foo;
    use protocol::lib::Bar;
    pub impl Bar for Foo { fn bar(&self) -> i32 ens: [result == 0] { 0 } }
";
const IMPORTS: &str = "use adapter_a::lib as A; use adapter_b::lib as B; use model::lib::Foo;";

#[test]
fn conflicting_exports_are_ambiguous_only_when_a_call_needs_a_selection() {
    let fixture = Fixture::new();
    for adapter in ["adapter_a", "adapter_b"] {
        let checked =
            fixture.check_package(&mut Session::default(), adapter, &["model", "protocol"]);
        assert_verified(&checked);
    }
    fixture.write(
        "app",
        &format!("{IMPORTS} fn ambiguous(foo: &Foo) -> i32 {{ foo.bar() }}"),
    );
    let rejected = fixture.check(&mut Session::default());
    assert_eq!(rejected.diagnostics.len(), 1, "{:#?}", rejected.diagnostics);
    let error = &rejected.diagnostics[0];
    assert!(
        error
            .message
            .contains("matches more than one implementation"),
        "{error:#?}"
    );
    assert_eq!(error.related.len(), 2, "{error:#?}");
    for provider in ["adapter_a", "adapter_b"] {
        assert!(
            error
                .related
                .iter()
                .any(|item| item.message.contains(provider)),
            "{error:#?}"
        );
        assert!(
            error
                .help
                .iter()
                .any(|item| item.contains("use impl") && item.contains(provider)),
            "{error:#?}"
        );
    }

    fixture.write(
        "app",
        &format!("{IMPORTS} fn ambiguous(foo: &Foo) -> i32 {{ protocol::lib::outer(foo) }}"),
    );
    let generic = fixture.check(&mut Session::default());
    assert_eq!(generic.diagnostics.len(), 1, "{:#?}", generic.diagnostics);
    assert_eq!(generic.diagnostics[0].related.len(), 2);

    fixture.write("app", &format!("{IMPORTS} fn coexist() {{}}"));
    assert_verified(&fixture.check(&mut Session::default()));
}

#[test]
fn selection_is_lexical_and_qualification_bypasses_the_default() {
    let fixture = Fixture::new();
    fixture.write_app_module(
        "first",
        r"
    use adapter_a::lib as A;
    use adapter_b::lib as B;
    use impl A::Bar for model::lib::Foo;
    pub fn get(foo: &model::lib::Foo) -> i32 ens: [result == 7] { foo.bar() }
    ",
    );
    let second = r"
        use adapter_a::lib as A;
        use adapter_b::lib as B;
        use impl B::Bar for model::lib::Foo;
        pub fn get(foo: &model::lib::Foo) -> i32 ens: [result == 0] { foo.bar() }
    ";
    fixture.write_app_module("second", second);
    let app = r"
        use adapter_a::lib as A;
        use adapter_b::lib as B;
        use model::lib::Foo;
        use impl B::Bar for Foo;
        fn main() {
            let foo = Foo { value: 11 };
            let a = first::get(&foo);
            let b = second::get(&foo);
            let selected = (&foo).bar();
            let qualified_a = A::Bar::bar(&foo);
            let own = A::own_default(&foo);
            #[assert(a == 7 && b == 0 && selected == 0 && qualified_a == 7 && own == 7)]
        }
    ";
    fixture.write("app", app);
    assert_verified(&fixture.check(&mut Session::default()));

    fixture.write_app_module(
        "second",
        &second.replace(
            "use impl B::Bar for model::lib::Foo;",
            "use pkg::first as Imported;",
        ),
    );
    let rejected = fixture.check(&mut Session::default());
    assert_eq!(rejected.diagnostics.len(), 1, "{:#?}", rejected.diagnostics);
    assert_eq!(rejected.diagnostics[0].related.len(), 2);
}

#[test]
fn nested_generic_dispatch_forwards_witness_and_selection_edits_invalidate_proofs() {
    let fixture = Fixture::new();
    let app = format!(
        r"
        {IMPORTS}
        use impl A::Bar for Foo;
        fn main() {{
            let foo = Foo {{ value: 11 }};
            let result = protocol::lib::outer(&foo);
            #[assert(result == 7)]
        }}
    "
    );
    fixture.write("app", &app);
    let mut session = Session::default();
    assert_verified(&fixture.check(&mut session));
    let warm = fixture.check(&mut session);
    assert_verified(&warm);
    assert!(warm.cache.hits > 0);
    let proof_cache = fixture.0.join("proofs.json");
    let mut seed = Session::default();
    seed.set_proof_cache_path(proof_cache.clone());
    assert_verified(&fixture.check(&mut seed));
    let outer = warm
        .functions
        .iter()
        .find(|function| function.signature.name == "main")
        .unwrap()
        .callees[0];
    let inner = warm.functions[outer].callees[0];
    let witness = warm.functions[inner].callees[0];
    assert!(
        warm.functions[witness]
            .signature
            .name
            .starts_with("adapter_a::lib::")
    );

    fixture.write("app", &app.replace("use impl A::Bar", "use impl B::Bar"));
    let edited = fixture.check(&mut session);
    let clean = fixture.check(&mut Session::default());
    assert!(
        edited
            .diagnostics
            .iter()
            .any(|item| item.message.contains("assertion")),
        "{:#?}",
        edited.diagnostics
    );
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.functions, clean.functions);
    assert_eq!(edited.summaries, clean.summaries);

    let mut cached = Session::default();
    cached.set_proof_cache_path(proof_cache);
    let disk = fixture.check(&mut cached);
    assert_eq!(disk.diagnostics, clean.diagnostics);
    assert_eq!(disk.functions, clean.functions);
    assert_eq!(disk.summaries, clean.summaries);
    assert!(
        disk.persistent_cache
            .is_some_and(|stats| stats.hits > 0 && stats.misses > 0)
    );
}

#[test]
fn generic_body_may_not_require_a_concrete_implementation_guarantee() {
    let fixture = Fixture::new();
    fixture.write(
        "app",
        r"
        use adapter_a::lib as A;
        use model::lib::Foo;
        use impl A::Bar for Foo;
        fn too_strong<T: protocol::lib::Bar>(foo: &T) -> i32 ens: [result == 7] { foo.bar() }
        fn main() {
            let foo = Foo { value: 11 };
            too_strong(&foo);
        }
    ",
    );
    let rejected = fixture.check_package(
        &mut Session::default(),
        "app",
        &["adapter_a", "model", "protocol"],
    );
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|item| item.code == "HUE-M009"
                && item.message.contains("Postcondition")
                && item.status.as_deref() == Some("UNPROVEN")),
        "{:#?}",
        rejected.diagnostics
    );
}

#[test]
fn repeated_provider_selection_through_diamond_reexports_has_one_identity() {
    let fixture = Fixture::new();
    fixture.write("via_a", "pub use adapter_a::lib as Reader;");
    fixture.write("via_b", "pub use via_a::lib::Reader;");
    fixture.write(
        "app",
        r"
        use via_a::lib::Reader as First;
        use via_b::lib::Reader as Second;
        use model::lib::Foo;
        use impl First::Bar for Foo;
        use impl Second::Bar for Foo;
        fn main() {
            let foo = Foo { value: 11 };
            let first = First::Bar::bar(&foo);
            let second = Second::Bar::bar(&foo);
            let selected = (&foo).bar();
            #[assert(first == 7 && second == 7 && selected == 7)]
        }
    ",
    );
    let checked = fixture.check_package(
        &mut Session::default(),
        "app",
        &["adapter_a", "model", "protocol", "via_a", "via_b"],
    );
    assert_verified(&checked);
    let main = checked
        .functions
        .iter()
        .find(|function| function.signature.name == "main")
        .unwrap();
    assert_eq!(main.callees.len(), 1);
}

#[test]
fn concrete_trait_arguments_survive_explicit_scoped_selection() {
    let fixture = Fixture::new();
    fixture.write(
        "protocol",
        "pub trait ReadAs<T> { pub fn read(&self) -> T; }",
    );
    fixture.write(
        "adapter_a",
        "pub impl protocol::lib::ReadAs<i32> for model::lib::Foo { fn read(&self) -> i32 { 7 } }",
    );
    fixture.write(
        "adapter_b",
        "pub impl protocol::lib::ReadAs<bool> for model::lib::Foo { fn read(&self) -> bool { true } }",
    );
    fixture.write(
        "app",
        &format!(
            r"
        {IMPORTS}
        use impl A::ReadAs<i32> for Foo;
        fn main() {{
            let foo = Foo {{ value: 11 }};
            let integer = (&foo).read();
            let boolean = B::ReadAs::<bool>::read(&foo);
            #[assert(integer == 7 && boolean)]
        }}
    "
        ),
    );
    assert_verified(&fixture.check(&mut Session::default()));
}

#[test]
fn one_provider_rejects_alias_equivalent_generic_applications() {
    let fixture = Fixture::new();
    fixture.write("protocol", "pub trait Marker<T> {}");
    fixture.write(
        "adapter_a",
        r"
        use protocol::lib::Marker as OtherName;
        use model::lib::Foo as Renamed;
        pub impl protocol::lib::Marker<usize> for model::lib::Foo {}
        pub impl OtherName<u64> for Renamed {}
    ",
    );
    let rejected =
        fixture.check_package(&mut Session::default(), "adapter_a", &["model", "protocol"]);
    let conflict = rejected.diagnostics[0]
        .coherence
        .as_ref()
        .expect("overlapping applications");
    assert_eq!(conflict.trait_arguments, ["u64"]);
    assert_eq!(conflict.receiver, "model::lib::Foo");
    assert_eq!(conflict.implementations.len(), 2);
}

fn assert_verified(check: &Check) {
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "hue-scoped-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        for (name, source) in [
            ("protocol", PROTOCOL),
            ("model", MODEL),
            ("adapter_a", ADAPTER_A),
            ("adapter_b", ADAPTER_B),
        ] {
            fixture.write(name, source);
        }
        fixture
    }

    fn file(&self, package: &str) -> PathBuf {
        match package {
            "app" => self.0.join("app/main.hue"),
            _ => self.0.join("externs").join(package).join("lib.hue"),
        }
    }

    fn write(&self, package: &str, source: &str) {
        let file = self.file(package);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, source).unwrap();
    }

    fn write_app_module(&self, name: &str, source: &str) {
        let dir = self.0.join("app");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{name}.hue")), source).unwrap();
    }

    fn check(&self, session: &mut Session) -> Check {
        self.check_package(
            session,
            "app",
            &["adapter_a", "adapter_b", "model", "protocol"],
        )
    }

    fn check_package(&self, session: &mut Session, package: &str, externs: &[&str]) -> Check {
        let paths = externs
            .iter()
            .map(|&name| (name.to_owned(), self.file(name)))
            .collect::<BTreeMap<_, _>>();
        session.check_with_externs(&self.file(package), Settings::default(), &paths)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn trait_queries_obey_scoped_provider_selection(){
    let fixture=Fixture::new();
    fixture.write("app",&format!(r#"{IMPORTS} use protocol::lib::Bar;
        fn query()->bool{{implements::<Foo>(Bar)}}"#));
    let check=fixture.check(&mut Session::default());
    assert!(check.diagnostics.iter().any(|d|d.message.contains("matches more than one implementation")),"{:#?}",check.diagnostics);
    fixture.write("app",&format!(r#"{IMPORTS} use protocol::lib::Bar; use impl A::Bar for Foo;
        fn main(){{
            #[assert(implements::<Foo>(Bar))];
            #[assert(implements::<Foo>(A::Bar))];
            #[assert(implements::<Foo>(B::Bar))];
            #[assert(!implements::<i32>(Bar))];
        }}"#));
    assert_verified(&fixture.check(&mut Session::default()));
}
