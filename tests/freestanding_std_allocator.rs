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

fn check_firmware(f:&Fixture,source:&str)->hue::Check {
    let mut session=Session::one_shot();
    session.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
    f.check(&mut session,source)
}

fn assert_layout_only_firmware(checked:&hue::Check) {
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    for storage_elision in [false,true] {
        let image=native::emit_firmware_c(checked,native::Optimizations {
            storage_elision,..Default::default()
        }).unwrap_or_else(|e|panic!("layout-only firmware requires actual independent proof: {e:?}"));
        assert!(image.header.contains("typedef struct { uint8_t *data; uint64_t len, cap; } hue_owned_string;"));
        assert!(image.c_sources.is_empty()&&image.foreign_units.is_empty()&&image.links.is_empty());
        let body=image.units.join("\n");
        for text in [image.header.as_str(),body.as_str()] {
            for forbidden in ["hue_string_extend","malloc(","realloc(","free(","hue_c_slot_"] {
                assert!(!text.contains(forbidden),"{forbidden} entered layout-only firmware");
            }
        }
    }
}

const INLINE_COMPACT:&str=r#"#[target(freestanding)]
use std::string::compact::compact_empty;
fn main()->i32 {
    let value=compact_empty();
    if !value.is_inline(){return 1;}
    if value.len()!=0{return 2;}
    if value.as_string()!=""{return 3;}
    0
}"#;
const INLINE_USER_ENUM:&str=r#"#[target(freestanding)]
use std::string::String;
enum Value { Inline(i32), Heap(@String) }
fn main()->i32 {
    let value:Value=Value::Inline(7);
    if value is Value::Inline {
        let inline:&Value::Inline=&value;
        if inline.0==7{ return 0; }
    }
    1
}"#;

#[test]
fn verified_inline_compact_value_keeps_its_layout_without_allocating_runtime() {
    let f=Fixture::new();
    let plain=f.check(&mut Session::one_shot(),INLINE_COMPACT);
    assert_dormant(&plain);
    let checked=check_firmware(&f,INLINE_COMPACT);
    assert_dormant(&checked);
    assert_layout_only_firmware(&checked);
    assert_layout_only_firmware(&check_firmware(&f,INLINE_USER_ENUM));
}

#[test]
fn layout_only_gate_does_not_grant_heap_trust_or_native_owner_authority() {
    let f=Fixture::new();
    // First prove the representation is genuinely admitted. Then alter just
    // the published proof status/effect, with no frontend diagnostics to hide
    // behind. A native backend must not emit this incomplete authority.
    for variant in 0..3 {
        let mut checked=check_firmware(&f,INLINE_COMPACT);
        assert_layout_only_firmware(&checked);
        let id=checked.project.functions.iter().position(|entry|
            entry.function.name=="main" && !checked.project.is_std_module(entry.module)).unwrap();
        match variant {
            0=>checked.summaries[id].status=VerificationStatus::Unverified,
            1=>checked.summaries[id].effects.may_deallocate=true,
            _=>checked.summaries[id].assumes_local_trust=true,
        }
        checked.diagnostics.clear();
        let error=native::emit_firmware_c(&checked,native::Optimizations::default()).err().expect("native proof gate");
        assert_eq!(error.code,"HUE-N003");
        assert!(error.reason.iter().any(|r|r.contains("layout-only String storage requires")));
    }

    let import="use std::string::compact::compact_empty;";
    for (index,source) in [
        format!("{FREE} {import} trusted ffi fn external()->i32 effects:[]; fn main()->i32{{let value=compact_empty(); if value.is_inline(){{external()}}else{{1}}}}"),
        format!("{FREE} {import} ffi export fn external()->i32{{0}} fn main()->i32{{let value=compact_empty(); if value.is_inline(){{0}}else{{1}}}}"),
        format!("{FREE} {import} fn guarded(n:i32)->i32{{#[trust(n<4,reason=\"fixture\")];n}} fn main()->i32{{let value=compact_empty(); if value.is_inline(){{guarded(3)}}else{{1}}}}"),
        format!("{FREE} {import} trusted ffi fn owner()->@i32 effects:[]; @fn main()->i32{{let value=compact_empty();let owned=owner();~owned;if value.is_inline(){{0}}else{{1}}}}"),
    ].into_iter().enumerate() {
        let mut checked=check_firmware(&f,&source);
        // The scalar foreign, export and local-trust fixtures deliberately
        // have valid frontend bodies. Only the owner ingress can fail earlier.
        if index<3 {
            assert!(checked.diagnostics.is_empty(),"{source}: {:#?}",checked.diagnostics);
        }
        if index==2 {
            assert!(checked.summaries.iter().any(|s|s.assumes_local_trust));
        }
        checked.diagnostics.clear();
        assert!(native::emit_firmware_c(&checked,native::Optimizations::default()).is_err(),"{source}");
    }
    // Keep named external freestanding policy unchanged. The new capability
    // applies only to the existing built-in C firmware environment.
    let mut external=hue::target::ExternalTarget::new(hue::ffi::CAbi::Sysv64);
    external.name=Some("MockBoard".into());
    external.environment=hue::resolve::TargetKind::Freestanding;
    let mut session=Session::one_shot();
    session.set_source_os(hue::target::SourceOs::Other);
    session.set_external_target(external);
    let mut c=f.check(&mut session,INLINE_USER_ENUM);
    c.diagnostics.clear();
    assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").is_err());

    // A real no-slot map remains unsupported even without inserting data.
    let map=check_firmware(&f,r#"#[target(freestanding)]
        use std::collections::HashMap;
        fn main()->i32{let map: HashMap<i32> = HashMap::new();if map.len()==0{0}else{1}}"#);
    assert!(map.diagnostics.is_empty(),"{:#?}",map.diagnostics);
    let error=native::emit_firmware_c(&map,native::Optimizations::default()).err().expect("map requires runtime");
    assert_eq!(error.code,"HUE-N003");
    assert!(error.reason.iter().any(|r|r.contains("container storage requires a fixed slot provider")));
}

#[test]
fn helper_requiring_string_operations_remain_unavailable_without_slots() {
    let f=Fixture::new();
    let refused=check_firmware(&f,r#"#[target(freestanding)]
        #[allocator(std::alloc::Refuse)]
        use std::string::compact::compact_string;
        @fn main()->i32 {
            let result=compact_string@("123456789012345678901234");
            if result==None{return 0;}
            let value=result.inner();~value;
            1
        }"#);
    assert!(refused.diagnostics.is_empty(),"{:#?}",refused.diagnostics);
    let error=native::emit_firmware_c(&refused,native::Optimizations::default()).err().expect("Refuse does not grant String helper");
    assert_eq!(error.code,"HUE-N003");
    assert!(error.reason.iter().any(|r|r.contains("container storage requires a fixed slot provider")));

    let mut reached=check_firmware(&f,&format!("{FREE} {COMPACT} {CALL} @fn main()->i32{{consume@()}}"));
    assert!(reached.diagnostics.iter().any(|d|d.code=="HUE-M013"),"{:#?}",reached.diagnostics);
    reached.diagnostics.clear();
    assert!(native::emit_firmware_c(&reached,native::Optimizations::default()).is_err());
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
