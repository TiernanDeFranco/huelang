use hue::{Check, Session, Settings, VerificationStatus};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const PROTOCOL: &str = r"
    pub trait Read<Index> {
        pub fn read(&self, channel: Index) -> i32
            req: [channel < 2]
            ens: [result >= 1];
    }

    pub fn checked<T: pkg::lib::Read<usize>>(item: &T, channel: usize) -> i32
        req: [channel < 2]
        ens: [result >= 1]
    {
        item.read(channel)
    }

    pub fn guarded<T: pkg::lib::Read<usize>>(item: &T, channel: usize) {
        if channel < 2 {
            let score = item.read(channel);
            #[assert(score >= 1)]
        }
    }
";

const MODEL: &str = r"
    pub struct Low { pub levels: [i32; 2] }
    pub struct High { pub levels: [i32; 2] }
";

const ADAPTER: &str = r"
    use protocol::lib::Read as ReadLevels;
    use model::lib::Low as LowSensor;
    impl ReadLevels<usize> for LowSensor {
        fn read(&self, channel: usize) -> i32 {
            let level = (*self).levels[channel];
            1
        }
    }
    impl protocol::lib::Read<usize> for model::lib::High {
        fn read(&self, channel: usize) -> i32 {
            let level = (*self).levels[channel];
            2
        }
    }
    impl ReadLevels<u8> for LowSensor {
        fn read(&self, channel: u8) -> i32 { 3 }
    }

    fn main() {
        let low = LowSensor { levels: [10, 12] };
        let high = model::lib::High { levels: [20, 24] };
        let lower = protocol::lib::checked(&low, 1);
        let upper = protocol::lib::checked(&high, 1);
        #[assert(lower >= 1 && upper >= 1)]
        protocol::lib::guarded(&low, 80);
        protocol::lib::guarded(&high, 0);
    }
";

#[test]
fn generic_trait_dispatch_verifies_across_three_packages() {
    let fixture = Fixture::new(ADAPTER);
    fixture.write("protocol.hue", PROTOCOL);
    fixture.write("model.hue", MODEL);
    let packages = fixture.packages();
    let check =
        Session::default().check_with_externs(&fixture.entry(), Settings::default(), &packages);
    assert_verified(&check);

    for name in ["model::lib::Low", "model::lib::High"] {
        for template in ["checked", "guarded"] {
            let instance_name = format!("{template}::<{name}>");
            let instance = check
                .functions
                .iter()
                .find(|function| function.signature.name == instance_name)
                .unwrap_or_else(|| panic!("Missing {instance_name}"));
            assert_eq!(instance.callees.len(), 1);
            let method = &check.functions[instance.callees[0]];
            assert!(method.signature.name.ends_with(&format!("::{name}::read")));
            assert!(method.signature.name.contains("Read::<u64>"));
            assert_eq!(
                check.summaries[instance.id].status,
                VerificationStatus::Verified
            );
        }
    }

    fixture.write(
        "main.hue",
        &ADAPTER.replace("checked(&high, 1)", "checked(&high, 2)"),
    );
    let bad =
        Session::default().check_with_externs(&fixture.entry(), Settings::default(), &packages);
    assert!(
        bad.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M009"
                && diagnostic.status.as_deref() == Some("VIOLATION")),
        "{:#?}",
        bad.diagnostics
    );

    fixture.write(
        "main.hue",
        &format!(
            "{ADAPTER}\nimpl protocol::lib::Read<usize> for model::lib::Low {{ fn read(&self, channel: usize) -> i32 {{ 1 }} }}"
        ),
    );
    let duplicate =
        Session::default().check_with_externs(&fixture.entry(), Settings::default(), &packages);
    assert!(
        duplicate.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "HUE-R009"
                && diagnostic.message.contains("overlapping implementation")
                && !diagnostic.related.is_empty()
        }),
        "{:#?}",
        duplicate.diagnostics
    );
}

#[test]
fn bound_lookup_rejects_missing_implementation_and_missing_effect_marker() {
    let source = r"
        trait Read { @fn read(&self) -> i32; }
        struct Sensor { id: i32 }
        impl Read for Sensor { fn read(&self) -> i32 { 7 } }
        @fn dispatch<T: Read>(item: &T) -> i32 { item.read@() }
        @fn main() {
            let value = Sensor { id: 5 };
            let result = dispatch@(&value);
            #[assert(result == 7)]
        }
    ";
    let fixture = Fixture::new(source);
    let mut session = Session::default();
    assert_verified(&session.check(&fixture.entry(), Settings::default()));

    fixture.write("main.hue", &source.replace("item.read@()", "item.read()"));
    let marker = session.check(&fixture.entry(), Settings::default());
    assert!(
        marker
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-T018"),
        "{:#?}",
        marker.diagnostics
    );

    fixture.write("main.hue", &source.replace("Sensor { id: 5 }", "5"));
    let missing = session.check(&fixture.entry(), Settings::default());
    assert!(
        missing.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "HUE-T015"
                && diagnostic
                    .message
                    .contains("no matching trait implementation")
                && !diagnostic.related.is_empty()
        }),
        "{:#?}",
        missing.diagnostics
    );
}

#[test]
fn changing_a_selected_implementation_invalidates_the_warm_proof() {
    let source = r"
        trait Read { fn read(&self) -> i32; }
        struct Sensor { id: i32 }
        impl Read for Sensor { fn read(&self) -> i32 { 1 } }
        fn dispatch<T: Read>(item: &T) -> i32 { item.read() }
        fn main() {
            let sensor = Sensor { id: 8 };
            let result = dispatch(&sensor);
            #[assert(result == 1)]
        }
    ";
    let fixture = Fixture::new(source);
    let mut session = Session::default();
    let settings = Settings::default();
    assert_verified(&session.check(&fixture.entry(), settings));
    let warm = session.check(&fixture.entry(), settings);
    assert_verified(&warm);
    assert_eq!(warm.cache.misses, 0);

    fixture.write("main.hue", &source.replace("-> i32 { 1 }", "-> i32 { 2 }"));
    let edited = session.check(&fixture.entry(), settings);
    let clean = Session::default().check(&fixture.entry(), settings);
    assert!(
        edited
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("assertion")),
        "{:#?}",
        edited.diagnostics
    );
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.summaries, clean.summaries);
}

#[test]
fn external_import_cycle_points_to_the_adapter_layout() {
    let fixture = Fixture::new("fn main() {}");
    fixture.write(
        "protocol.hue",
        "use model::lib::Sensor; pub trait Read { pub fn read(&self); }",
    );
    fixture.write(
        "model.hue",
        "use protocol::lib::Read; pub struct Sensor { id: i32 }",
    );
    let check = Session::default().check_with_externs(
        &fixture.entry(),
        Settings::default(),
        &fixture.packages(),
    );
    let cycle = check
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "HUE-R005")
        .unwrap_or_else(|| panic!("{:#?}", check.diagnostics));
    assert!(cycle.message.contains("protocol") && cycle.message.contains("model"));
    assert!(!cycle.related.is_empty());
    assert!(
        cycle
            .help
            .iter()
            .any(|help| help.contains("package that imports both"))
    );
}

fn assert_verified_with_unused_std_templates(check:&Check) {
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let entry=check.functions.iter().find(|f|f.signature.name=="main").expect("fixture main").id;
    let mut reachable=std::collections::BTreeSet::new();
    let mut pending=vec![entry];
    while let Some(id)=pending.pop(){
        if reachable.insert(id){pending.extend(check.functions[id].callees.iter().copied());}
    }
    for (function,summary) in check.functions.iter().zip(&check.summaries){
        if summary.status==VerificationStatus::Declared {
            // The example imports std collections with generic templates
            // that are intentionally not verified until selected. No
            // application function or reachable body may use this exemption.
            assert!(check.project.is_std_module(check.project.functions[function.id].module)
                && function.signature.type_params>0 && !reachable.contains(&function.id)
                && !summary.has_assumptions(),"{function:?} {summary:?}");
        } else {
            assert_eq!(summary.status,VerificationStatus::Verified,"{function:?}");
        }
    }
}

fn assert_verified(check: &Check) {
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(
        check
            .summaries
            .iter()
            .all(|summary| summary.status == VerificationStatus::Verified)
    );
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("hue-bound-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let fixture = Self(path);
        fixture.write("main.hue", source);
        fixture
    }

    fn entry(&self) -> PathBuf {
        self.0.join("main.hue")
    }

    fn packages(&self) -> BTreeMap<String, PathBuf> {
        ["protocol", "model"]
            .into_iter()
            .map(|name| {
                (
                    name.to_owned(),
                    self.0.join("externs").join(name).join("lib.hue"),
                )
            })
            .collect()
    }

    fn write(&self, name: &str, source: &str) {
        let path = if name == "main.hue" {
            self.entry()
        } else {
            self.0
                .join("externs")
                .join(name.trim_end_matches(".hue"))
                .join("lib.hue")
        };
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn bounded_receiver_preserves_independent_copy_parameters() {
    let source = r"
        trait Key { fn enabled(&self) -> bool; }
        struct Enabled { value: i32 }
        struct Disabled { value: i32 }
        struct Payload { pub a: i32, pub b: bool }
        impl Key for Enabled { fn enabled(&self) -> bool { true } }
        impl Key for Disabled { fn enabled(&self) -> bool { false } }
        fn select<K: Key, V: Copy>(key: &K, value: V) -> Option<V> {
            let local: V = value;
            if key.enabled() { Option::Some(local) } else { None }
        }
        fn main() -> i32 {
            let yes = Enabled { value: 1 };
            let no = Disabled { value: 0 };
            let input: u64 = 7;
            let a: Option<u64> = select(&yes, input);
            let record: Option<Payload> = select(&yes, Payload { a: 42, b: true });
            let rejected: Option<bool> = select(&no, true);
            match a { Some(v) => { if v != 7 { return 1; } }, None => { return 2; } };
            match record { Some(p) => { if p.a != 42 || !p.b { return 3; } }, None => { return 4; } };
            match rejected { Some(_) => { return 5; }, None => {} };
            0
        }
    ";
    let fixture = Fixture::new(source);
    let mut session = Session::default();
    let check = session.check(&fixture.entry(), Settings::default());
    assert_verified(&check);
    let instance = check.functions.iter().find(|f| f.signature.name.starts_with("select::<") && f.signature.name.contains("Enabled")).unwrap();
    assert_eq!(instance.signature.type_params, 1);
    assert_eq!(instance.callees.len(), 1);
    fixture.write("main.hue", &source.replace("select<K: Key, V: Copy>", "select<K: Key, V>"));
    let bad = session.check(&fixture.entry(), Settings::default());
    assert!(bad.diagnostics.iter().any(|d| d.code == "HUE-R009" && d.message.contains("require Copy")));
}

#[test]
fn bound_witness_projects_from_a_nominal_record_parameter() {
    let source = include_str!("../examples/generic_keyed_record/main.hue");
    let fixture = Fixture::new(source);
    let mut session = Session::default();
    let check = session.check(&fixture.entry(), Settings::default());
    assert_verified(&check);
    for method in ["select", "reversed"] {
        let instance = check.functions.iter().find(|f| f.signature.name.starts_with(&format!("{method}::<")) && f.signature.name.contains("Enabled")).unwrap();
        assert_eq!(instance.signature.type_params, 1);
        assert_eq!(instance.callees.len(), 1);
        assert!(check.functions[instance.callees[0]].signature.name.ends_with("Enabled::enabled"));
    }
    let missing = source.replace("key:Enabled{value:1},value:Payload", "key:7,value:Payload");
    fixture.write("main.hue", &missing);
    let bad = session.check(&fixture.entry(), Settings::default());
    assert!(bad.diagnostics.iter().any(|d| d.code == "HUE-T015" && d.message.contains("no matching trait implementation")));
    let wrong = source.replace("select(&a)", "select(&c)");
    fixture.write("main.hue", &wrong);
    let bad = session.check(&fixture.entry(), Settings::default());
    assert!(bad.diagnostics.iter().any(|d| d.code == "HUE-T015" && d.message.contains("no matching trait implementation")));
}

#[test]
fn inherent_interface_bound_uses_static_witness_for_nominal_receiver(){
    let source=include_str!("../examples/bounded_inherent/main.hue");
    let f=Fixture::new(source);let mut session=Session::default();
    let checked=session.check(&f.entry(),Settings::default());assert_verified_with_unused_std_templates(&checked);
    let actual=checked.functions.iter().filter(|func|func.signature.name.contains("::lookup::<")&&func.signature.name.contains("::Key")).collect::<Vec<_>>();
    assert_eq!(actual.len(),2,"{actual:?}");
    for method in actual {
        assert_eq!(method.signature.type_params,1);assert!(method.callees.iter().any(|&id|checked.functions[id].signature.name.ends_with("Key::equal")));
    }
    let bad=source.replace("struct Key { x:u64 }","struct Key { x:u64 }\nstruct Missing { x:u64 }")
        .replace("let k=Key{x:12}","let k=Missing{x:12}").replace("Entry::<Key,Payload>::new(Key{x:12},Payload{a:42,b:true})","Entry{key:Missing{x:12},value:Payload{a:42,b:true}}");
    f.write("main.hue",&bad);let missing=session.check(&f.entry(),Settings::default());
    assert!(missing.diagnostics.iter().any(|d|d.message.contains("no visible matching trait implementation")),"{:#?}",missing.diagnostics);
    f.write("main.hue",&format!("{source}\nimpl<K,V> Entry<K,V> {{ pub fn lookup(&self,key:&K)->Option<V>{{None}} }}"));
    let overlap=session.check(&f.entry(),Settings::default());assert!(overlap.diagnostics.iter().any(|d|d.message.contains("overlapping inherent method")),"{:#?}",overlap.diagnostics);
    let missing_constructor=source.replace("struct Key { x:u64 }","struct Key { x:u64 }\nstruct Missing {x:u64}")
        .replace("Entry::<Key,Payload>::key_supported()","Entry::<Missing,Payload>::key_supported()");
    f.write("main.hue",&missing_constructor);let bad=session.check(&f.entry(),Settings::default());
    assert!(bad.diagnostics.iter().any(|d|d.message.contains("associated function or visible trait witness")),"{:#?}",bad.diagnostics);
    f.write("main.hue",source);assert_verified_with_unused_std_templates(&session.check(&f.entry(),Settings::default()));
}

#[test]
fn inherent_interface_bound_selects_witness_in_caller_package(){
    let f=Fixture::new(r#"
use protocol::lib::{Key,Entry};use model::lib::Foreign;
impl Key for Foreign {fn enabled(&self)->bool{true}}
fn main()->i32{
 let a=Entry::<Foreign,i32>::new(Foreign{n:7},42);
 if !Entry::<Foreign,i32>::key_supported(){return 3;}
 let result=a.select();if result==None{return 1;}if result.inner()!=42{return 2;}0
}
"#);
    f.write("protocol.hue",r#"
pub trait Key{pub fn enabled(&self)->bool;}
pub struct Entry<K,V>{pub key:K,pub value:V}
impl<K:Key,V:Copy> Entry<K,V>{
 pub fn new(key:K,value:V)->Self{Entry{key:key,value:value}}
 pub fn key_supported()->bool{true}
 pub fn select(&self)->Option<V>{if (&(*self).key).enabled(){Option::Some((*self).value)}else{None}}
}
"#);
    f.write("model.hue","pub struct Foreign {pub n:i32}");
    let packages=f.packages();let mut session=Session::default();
    let check=session.check_with_externs(&f.entry(),Settings::default(),&packages);assert_verified(&check);
    let instance=check.functions.iter().find(|f|f.signature.name.contains("::select::<")&&f.signature.name.contains("Foreign")).unwrap();
    assert_eq!(instance.signature.type_params,1);assert!(instance.callees.iter().any(|&id|check.functions[id].signature.name.ends_with("Foreign::enabled")));
    let src=fs::read_to_string(f.entry()).unwrap();f.write("main.hue",&src.replace("impl Key for Foreign {fn enabled(&self)->bool{true}}",""));
    let bad=session.check_with_externs(&f.entry(),Settings::default(),&packages);assert!(bad.diagnostics.iter().any(|d|d.message.contains("associated function or visible trait witness")||d.message.contains("no visible trait witness")||d.message.contains("no visible matching trait implementation")),"{:#?}",bad.diagnostics);
}
