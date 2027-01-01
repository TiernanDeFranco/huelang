use hue::{Session, Settings, VerificationStatus, native};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicUsize, Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!("hue-dormant-std-allocator-{}-{}",
            std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn check(&self, session: &mut Session, source: &str) -> hue::Check {
        let entry = self.0.join("main.hue");
        fs::write(&entry, source).unwrap();
        session.check(&entry, Settings::default())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}
fn std_function(check: &hue::Check, name: &str) -> usize {
    check.project.functions.iter().position(|entry|
        check.project.is_std_module(entry.module) && entry.function.name == name).unwrap()
}
const FREE: &str = "#[target(freestanding)]";
const ARRAY: &str = "use std::string::compact::compact_empty; use std::array::get; fn main()->i32{let values=[1,2,3];let n=get(&values,1);#[assert(n==2)];0}";
const TEXT: &str = r#"use std::string::compact::compact_empty; use std::string::len_bytes; fn main()->i32{if len_bytes("abc")==3{0}else{1}}"#;
const COMPACT: &str = "use std::string::compact::{CompactString,compact_string};";
const CALL: &str = r#"@fn consume()->i32{let r=compact_string@("123456789012345678901234");if r==None{return 0;}let value=r.inner();~value;0}"#;

fn assert_dormant(check: &hue::Check) {
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    for name in ["compact_string", "compact_string_from_bytes", "compact_append"] {
        let id=std_function(check,name);
        assert_eq!(check.summaries[id].status, VerificationStatus::Unavailable, "{name}");
        assert!(!check.summaries[id].independently_verified());
        assert!(check.inferred_contracts[id].is_none());
        assert!(check.reports[id].proven_sites.is_empty());
        assert!(check.reports[id].diagnostics.is_empty());
    }
    assert!(check.runtime_entry_summary().unwrap().independently_verified());
}
fn assert_firmware(f: &Fixture, source: &str) {
    let mut session=Session::one_shot();
    session.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
    let check=f.check(&mut session,source);
    assert_dormant(&check);
    let artifact=native::emit_firmware_c(&check,native::Optimizations::default())
        .unwrap_or_else(|e| panic!("allocation-free program remains native for {source}: {e:?}"));
    assert!(artifact.c_sources.is_empty()&&artifact.foreign_units.is_empty()&&artifact.links.is_empty());
    let units=artifact.units.join("\n");
    assert!(!units.contains("malloc(")&&!artifact.header.contains("malloc("));
}
#[test]
fn plain_freestanding_std_get_and_text_ignore_only_dormant_missing_allocator() {
    let f=Fixture::new();
    let mut s=Session::default();
    // Lazy import alone does not necessarily load the compact module.
    // Verify that ordinary allocation-free std works, then explicitly import
    // an inline-only capability to exercise the loaded-but-dormant bodies.
    for source in [
        "use std::array::get; fn main()->i32{let values=[1,2,3];let n=get(&values,1);#[assert(n==2)];0}",
        r#"use std::string::len_bytes; fn main()->i32{if len_bytes("abc")==3{0}else{1}}"#,
    ] {
        let check=f.check(&mut s,&format!("{FREE} {source}"));
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        assert!(check.runtime_entry_summary().unwrap().independently_verified());
    }
    for source in [ARRAY, TEXT, r#"use std::string::compact::compact_empty; use std::string::len_bytes; fn size()->usize{len_bytes("abc")} fn main()->i32{if size()==3{0}else{1}}"#] {
        let free=format!("{FREE} {source}");
        assert_dormant(&f.check(&mut s,&free));
        assert_firmware(&f,&free);
    }
}

#[test]
fn inline_compact_value_verifies_but_firmware_container_representation_is_unsupported() {
    let f=Fixture::new();
    let source=format!("{FREE} {}", r#"use std::string::compact::compact_empty; fn main()->i32{let v=compact_empty(); if v.is_inline(){0}else{1}}"#);
    let plain=f.check(&mut Session::one_shot(),&source);
    assert_dormant(&plain);
    let mut firmware=Session::one_shot();
    firmware.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
    let checked=f.check(&mut firmware,&source);
    assert_dormant(&checked);
    // The existing native backend requires a fixed slot provider for a
    // reachable heap-bearing container representation, even for this inline
    // variant. Availability of dormant helpers does not expand that backend.
    let error=native::emit_firmware_c(&checked,native::Optimizations::default()).err().expect("firmware container storage remains unsupported");
    assert_eq!(error.code,"HUE-N003");
    assert!(error.reason.iter().any(|reason|reason=="firmware container storage requires a fixed slot provider"));
}

#[test]
fn authored_allocation_reachable_std_reference_export_and_trait_remain_errors() {
    let f=Fixture::new();
    let cases=[
        format!("{FREE} @fn unused(){{let p=try_alloc@(1);}} {ARRAY}"),
        format!("{FREE} {COMPACT} {CALL} @fn main()->i32{{consume@()}}"),
        format!("{FREE} {COMPACT} {CALL} fn main()->i32{{0}}"),
        format!("{FREE} {COMPACT} fn main()->i32{{let cb: @fn(string) -> Option<CompactString> = compact_string;0}}"),
        format!(r#"{FREE} {COMPACT} @fn main()->i32{{let cb: @fn(string) -> Option<CompactString> = compact_string;let r=cb@("123456789012345678901234");if r==None{{return 0;}}let value=r.inner();~value;0}}"#),
        format!("{FREE} {COMPACT} {CALL} trusted ffi export @fn exported()->i32{{consume@()}} fn main()->i32{{0}}"),
        format!("{FREE} {COMPACT} {CALL} trait Reader{{@fn read(&self)->i32;}} struct Item{{n:i32}} impl Reader for Item{{@fn read(&self)->i32{{consume@()}}}} @fn dispatch<T:Reader>(item:&T)->i32{{item.read@()}} @fn main()->i32{{let item=Item{{n:0}};dispatch@(&item)}}"),
    ];
    for source in cases {
        let mut c=f.check(&mut Session::one_shot(),&source);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-M013"),"{source}\n{:#?}",c.diagnostics);
        assert!(native::emit(&c).is_err());
        if source.contains("exported")||source.contains("cb@(")||source.contains("consume@()") {
            c.diagnostics.clear();
            // A diagnostic-cleared executable cannot emit a reached
            // unverified function reference or native export.
            assert!(native::emit(&c).is_err(),"{source}");
        }
    }
}

#[test]
fn explicit_allocator_and_scoped_refusal_do_not_become_unavailable() {
    let f=Fixture::new();
    let mut s=Session::default();
    let root=format!("{FREE} #[allocator(std::alloc::Refuse)] {COMPACT} {CALL} @fn main()->i32{{consume@()}}");
    let c=f.check(&mut s,&root);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    for name in ["compact_string","compact_string_from_bytes","compact_append"] {
        assert!(c.summaries[std_function(&c,name)].independently_verified(),"{name}");
    }
    let scoped=format!("{FREE} {ARRAY} @fn scoped(){{#[allocator(std::alloc::Refuse)] let r=try_alloc@(1);#[assert(r==None)];}}");
    assert_dormant(&f.check(&mut s,&scoped));
    assert_firmware(&f,&scoped);
}

#[test]
fn warm_target_and_reference_edits_cannot_reuse_unavailable_proofs() {
    let f=Fixture::new();
    let mut s=Session::default();
    let free=format!("{FREE} {ARRAY}");
    assert_dormant(&f.check(&mut s,&free));
    let host=f.check(&mut s,&format!("#[target(hosted)] {ARRAY}"));
    assert!(host.diagnostics.is_empty(),"{:#?}",host.diagnostics);
    assert!(host.summaries[std_function(&host,"compact_string")].independently_verified());
    assert_dormant(&f.check(&mut s,&free));
    let reached=f.check(&mut s,&format!("{FREE} {COMPACT} {CALL} @fn main()->i32{{consume@()}}"));
    assert!(reached.diagnostics.iter().any(|d|d.code=="HUE-M013"),"{:#?}",reached.diagnostics);
    assert_dormant(&f.check(&mut s,&free));
}

#[test]
fn custom_std_override_and_direct_audit_keep_authored_errors() {
    let f=Fixture::new();
    let replacement=f.0.join("replacement");
    fs::create_dir(&replacement).unwrap();
    let lib=replacement.join("lib.hue");
    fs::write(&lib,"pub fn good()->i32{0} pub @fn bad(){let p=try_alloc@(1);}").unwrap();
    let entry=f.0.join("main.hue");
    fs::write(&entry,format!("{FREE} use std::lib::good; fn main()->i32{{good()}}")).unwrap();
    let check=|path:&std::path::Path| {
        let out=Command::new(env!("CARGO_BIN_EXE_hue")).arg("verify").arg(path)
            .args(["--clean","--json"]).env("HUE_STD_PATH",&replacement).output().unwrap();
        assert_eq!(out.status.code(),Some(1),"{out:?}");
        let value:serde_json::Value=serde_json::from_slice(&out.stdout).unwrap();
        assert!(value["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-M013"),"{value:#}");
    };
    check(&entry);
    fs::write(&lib,format!("{FREE} pub fn good()->i32{{0}} pub @fn bad(){{let p=try_alloc@(1);}}")).unwrap();
    check(&lib);
}


#[test]
fn library_body_using_unavailable_allocator_is_still_rejected() {
    use hue::resolve::{PackageGraph, PackageKind, SourcePackage, TargetKind};
    let f=Fixture::new();
    let entry=f.0.join("lib.hue");
    fs::write(&entry,format!("{COMPACT} pub {CALL}")).unwrap();
    let graph=PackageGraph {
        name:"library".into(), root:SourcePackage{entry,source_root:f.0.clone(),
            kind:PackageKind::Lib,dependencies:Default::default()},
        dependencies:Default::default(),target:Some(TargetKind::Freestanding),
        firmware:None,ape:false,forbid_heap:false,asset_limits:Default::default(),
        native_interfaces:Default::default(),package_dirs:[f.0.clone()].into(),
    };
    let c=Session::one_shot().check_package(&graph,Settings::default());
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-M013"),"{:#?}",c.diagnostics);
    assert!(native::emit_c_archive(&c,native::Optimizations::default()).is_err());
}
