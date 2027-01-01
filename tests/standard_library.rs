use hue::{Check, Session, Settings};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn fixture(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(relative)
}

fn assert_std_sources(check: &Check, expected: &[&str]) {
    let project = &check.project;
    let mut actual: Vec<_> = (0..project.modules.len())
        .filter(|&id| project.is_std_module(id) && project.module_source(id).is_some())
        .map(|id| project.qualified_module(id))
        .collect();
    actual.sort();
    assert_eq!(actual, expected);
}

#[test]
fn std_math_example_verifies_with_only_the_math_module() {
    let check = Session::default().check(
        &fixture("../examples/valid/std_math.hue"),
        Settings::default(),
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert_std_sources(&check, &["std::lib", "std::math"]);
}

#[test]
fn scalar_simd_and_dense_storage_references_are_verified_without_std() {
    for relative in [
        "../examples/dense_storage/main.hue",
        "../examples/simd_reference/main.hue",
    ] {
        let check = Session::default().check(&fixture(relative), Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{relative}: {:#?}",
            check.diagnostics
        );
        assert_std_sources(&check, &[]);
    }
}

#[test]
fn replacement_std_keeps_implicit_impls_outside_the_imported_module() {
    let root = std::env::temp_dir().join(format!("hue-std-override-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let library = root.join("custom");
    fs::create_dir(&library).unwrap();
    fs::write(library.join("lib.hue"), "pub fn value() -> i32 { 1 }").unwrap();
    fs::write(
        library.join("elsewhere.hue"),
        "pub trait Echo { pub fn echo(self) -> i32; }
         impl Echo for i32 { fn echo(self) -> i32 { self } }",
    )
    .unwrap();
    let entry = root.join("main.hue");
    for input in [
        "use std::lib::value; fn main() -> i32 { value().echo() }",
        "fn f(std: i32) -> i32 { std.echo() } fn main() -> i32 { f(0) }",
    ] {
        fs::write(&entry, input).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&root)
            .env("HUE_STD_PATH", &library)
            .arg("verify")
            .arg(&entry)
            .arg("--clean")
            .output()
            .unwrap();
        assert!(output.status.success(), "{input}: {output:?}");
    }
}

#[test]
fn source_library_pass_cases_and_negative_obligations() {
    for (relative, expected) in [
        (
            "pass/std_freestanding.hue",
            &["std::array", "std::clone", "std::collections", "std::collections::dense_index", "std::collections::fixed_map", "std::collections::fixed_set", "std::collections::fixed_vec", "std::collections::inline_vec", "std::collections::key", "std::collections::map", "std::collections::set", "std::lib", "std::option", "std::string", "std::string::inline", "std::syntax"][..],
        ),
        (
            "pass/inferred_and_staged_std.hue",
            &["std::lib", "std::primitive"],
        ),
        (
            "../examples/valid/std_inline_buffer.hue",
            &["std::clone", "std::collections", "std::collections::buffer", "std::collections::dense_index", "std::collections::fixed_map", "std::collections::fixed_set", "std::collections::fixed_vec", "std::collections::inline_vec", "std::collections::key", "std::collections::map", "std::collections::set", "std::lib", "std::syntax"],
        ),
        ("../examples/data_stacks", &["std::array", "std::lib"]),
    ] {
        let check = Session::default().check(&fixture(relative), Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{relative}: {:#?}",
            check.diagnostics
        );
        assert_std_sources(&check, expected);
    }
    for (relative, code) in [
        ("fail/std_hosted_capability.hue", "HUE-R004"),
        ("fail/inferred_caller_bound.hue", "HUE-M009"),
    ] {
        let check = Session::default().check(&fixture(relative), Settings::default());
        assert_eq!(
            check.diagnostics[0].code, code,
            "{relative}: {:#?}",
            check.diagnostics
        );
        if relative.contains("inferred") {
            let diagnostic = &check.diagnostics[0];
            assert_eq!(
                check.inferred_requirements[0].as_deref(),
                Some("i < items.len()")
            );
            assert_eq!(diagnostic.status.as_deref(), Some("VIOLATION"));
            assert!(diagnostic.required[0].contains("i < items.len()"));
            assert!(diagnostic.related[0].message.contains("inferred"));
        }
    }
}

#[test]
fn library_call_json_points_at_source_contract_and_reports_known_values() {
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(fixture("diagnostics/std_call_bound.hue"))
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let diagnostic = &result["diagnostics"][0];
    assert_eq!(diagnostic["code"], "HUE-M009");
    assert_eq!(diagnostic["status"], "VIOLATION");
    assert!(
        diagnostic["required"][0]
            .as_str()
            .unwrap()
            .contains("index < items.len()")
    );
    let known = diagnostic["known"][0].as_str().unwrap();
    assert!(
        known.contains("index = 3") && known.contains("items.len() = 3"),
        "{known}"
    );
    assert!(
        diagnostic["related"][0]["location"]["path"]
            .as_str()
            .unwrap()
            .ends_with("array.hue")
    );
    assert_eq!(
        diagnostic["related"][0]["location"]["source_line"],
        "    req: [index < items.len()]"
    );
}

#[test]
fn standard_proofs_rebase_between_projects_and_incremental_diagnostics_match() {
    let settings = Settings::default();
    let mut session = Session::default();
    // Same std closure, but fewer application functions before the library.
    let first = session.check_edited_entry(
        &fixture("incremental/prime.hue"),
        settings,
        &Default::default(),
        "use std::array::get; fn first() -> i32 { let a = [1, 2]; get(&a, 1) }".into(),
    );
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_std_sources(&first, &["std::array", "std::lib"]);
    assert!(first.std_cache.misses > 0);

    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("hue-library-cache-{}-{id}", std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    for name in ["main.hue", "helper.hue"] {
        fs::copy(fixture(&format!("incremental/{name}")), root.join(name)).unwrap();
    }
    let entry = root.join("main.hue");
    let reused = session.check(&entry, settings);
    assert!(reused.diagnostics.is_empty(), "{:#?}", reused.diagnostics);
    assert_std_sources(&reused, &["std::array", "std::lib"]);
    assert_eq!(reused.std_portable_hits, first.std_cache.misses);
    assert_eq!(reused.std_cache.misses, 0);
    assert!(reused.cache.misses >= 3);
    let clean = Session::default().check(&entry, settings);
    assert_eq!(reused.summaries, clean.summaries);
    for (actual, expected) in reused.reports.iter().zip(&clean.reports) {
        assert_eq!(actual.proven_sites, expected.proven_sites);
        assert_eq!(actual.reached_calls, expected.reached_calls);
        assert_eq!(actual.states, expected.states);
    }

    fs::write(root.join("helper.hue"), "pub fn index() -> usize { 3 }\n").unwrap();
    let invalid = session.check(&entry, settings);
    let clean_invalid = Session::default().check(&entry, settings);
    assert_eq!(invalid.diagnostics, clean_invalid.diagnostics);
    assert_eq!(invalid.diagnostics[0].code, "HUE-M009");
    assert_eq!(invalid.cache.misses, 2);
    assert_eq!(invalid.std_cache.misses, 0);

    let edit = include_str!("incremental/prime.hue");
    let changed = session.check_edited_entry(&entry, settings, &Default::default(), edit.into());
    let fresh = Session::check_entry_text(&entry, settings, &Default::default(), edit.into());
    assert!(changed.diagnostics.is_empty(), "{:#?}", changed.diagnostics);
    assert_std_sources(&changed, &["std::lib", "std::primitive"]);
    assert_eq!(changed.std_portable_hits, 0);
    assert_eq!(changed.summaries, fresh.summaries);
    assert_eq!(changed.diagnostics, fresh.diagnostics);
}

#[test]
fn portable_std_proofs_exclude_foreign_wrappers_and_preserve_caller_trust() {
    let source = r#"
use std::fs::read_all;
use std::ffi::CStr;
@fn main() {
    let mut data: [u8; 4] = [0, 0, 0, 0];
    let _transfer = read_all@(CStr::literal("asset.bin"), &mut data);
}
"#;
    let mut session = Session::default();
    session.explain_cache(true);
    for (index, path) in ["incremental/prime.hue", "incremental/main.hue"]
        .into_iter()
        .enumerate()
    {
        let check = session.check_edited_entry(
            &fixture(path),
            Settings::default(),
            &Default::default(),
            source.into(),
        );
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        assert_std_sources(&check, &["std::ffi", "std::fs", "std::lib", "std::result"]);
        assert!(check.assumes_foreign_contracts());
        if index == 1 {
            assert!(check.std_portable_hits > 0);
        }
        let provider=check.project.lookup_function(0,&["std".into(),"fs".into(),"read_all".into()]).unwrap();
        let provider_name=check.functions[provider].signature.name.as_str();
        assert!(provider_name.starts_with("provider(")&&provider_name.ends_with("::read_all"));
        for name in ["main", "read_all_native", provider_name, "hue_fs_open"] {
            let id = check
                .functions
                .iter()
                .find(|f| f.signature.name == name)
                .unwrap()
                .id;
            if name == "hue_fs_open" {
                assert_eq!(
                    check.summaries[id].status,
                    hue::VerificationStatus::Declared
                );
            } else {
                assert!(check.summaries[id].assumes_foreign_contracts, "{name}");
            }
            assert_eq!(check.cache_decisions[id], "cold", "{name}");
        }
    }
}

#[test]
fn fixed_capacity_slot_map_checks_reuse_aliasing_and_call_effects() {
    let settings = Settings::default();
    let mut session = Session::default();
    for path in [
        fixture("pass/slot_map.hue"),
        fixture("../examples/valid/slot_map.hue"),
    ] {
        let check = session.check(&path, settings);
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        assert!(
            check
                .summaries
                .iter()
                .zip(&check.project.functions)
                .filter(|(_, entry)| !check.project.is_std_module(entry.module))
                .all(|(summary, _)| {
                    summary.allocation == hue::syntax::AllocationEffect::Free
                        && !summary.effects.may_allocate
                        && !summary.assumes_allocation_success
                })
        );
    }
    for (path, code, status) in [
        ("fail/slot_map_stale_key.hue", "HUE-M006", Some("VIOLATION")),
        (
            "fail/slot_map_effect_invalidation.hue",
            "HUE-M006",
            Some("UNPROVEN"),
        ),
        (
            "fail/slot_map_pointer_after_move.hue",
            "HUE-M003",
            Some("VIOLATION"),
        ),
        ("fail/slot_map_owning_payload.hue", "HUE-T015", None),
    ] {
        let check = session.check(&fixture(path), settings);
        assert_eq!(check.diagnostics.len(), 1, "{:#?}", check.diagnostics);
        assert_eq!(check.diagnostics[0].code, code);
        assert_eq!(check.diagnostics[0].status.as_deref(), status);
    }
}

#[test]
fn slot_map_incremental_effect_changes_invalidate_caller_facts() {
    let mut path = std::env::temp_dir();
    path.push(format!("hue-slot-effect-{}.hue", std::process::id()));
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(path.clone());
    let settings = Settings::default();
    let mut session = Session::default();
    let mutating = include_str!("fail/slot_map_effect_invalidation.hue");
    let readonly = mutating.replace("(*items).take(key);", "(*items).get(key);");
    fs::write(&path, readonly).unwrap();
    let first = session.check(&path, settings);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    let warm = session.check(&path, settings);
    assert_eq!(warm.cache.misses, 0);
    fs::write(&path, mutating).unwrap();
    let edited = session.check(&path, settings);
    let clean = Session::default().check(&path, settings);
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.summaries, clean.summaries);
    assert_eq!(edited.diagnostics.len(), 1);
    assert_eq!(edited.diagnostics[0].code, "HUE-M006");
    assert_eq!(edited.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
}

#[test]
fn lexical_paths_load_only_path_and_shared_copy_helper() {
    let entry=fixture("../examples/path_lexical/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert_std_sources(&check,&["std::clone","std::lib","std::path"]);
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify").arg(entry).args(["--deny-trust","--deny-unchecked","--json"])
        .output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
}

#[test]
fn json_lexer_verifies_with_only_its_source_module() {
    let entry=fixture("../examples/json_lexer/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert_std_sources(&check,&["std::json","std::lib"]);
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify").arg(entry).args(["--deny-trust","--deny-unchecked","--json"])
        .output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
}

#[test]
fn json_document_parser_verifies_with_only_json_source() {
    let entry=fixture("../examples/json_document/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert_std_sources(&check,&["std::json","std::lib"]);
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify").arg(entry).args(["--deny-trust","--deny-unchecked","--json"])
        .output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
}

#[test]
fn json_integer_decoding_verifies_at_full_width() {
    let entry=fixture("../examples/json_integer/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert_std_sources(&check,&["std::json","std::lib"]);
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify").arg(entry).args(["--deny-trust","--deny-unchecked","--json"])
        .output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
}

#[test]
fn json_string_decoding_verifies_with_explicit_disjoint_buffers() {
    let entry=fixture("../examples/json_strings/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert_std_sources(&check,&["std::json","std::json::strings","std::lib","std::unicode"]);
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify").arg(entry).args(["--deny-trust","--deny-unchecked","--json"])
        .output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
}
#[test]
fn json_string_encoding_verifies_without_trust_or_unchecked(){
    let entry=fixture("../examples/json_encode/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert_std_sources(&check,&["std::json","std::json::strings","std::lib","std::unicode"]);
    let output=Command::new(env!("CARGO_BIN_EXE_hue")).arg("verify").arg(entry)
        .args(["--deny-trust","--deny-unchecked","--json"]).output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn json_string_encoding_native_backends_match_external_oracle(){
    let cli=PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let entry=fixture("../examples/json_encode/main.hue");
    let nonce=std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root=std::env::temp_dir().join(format!("hue-json-encode-native-{}-{nonce}",std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    let _cleanup=Cleanup(root.clone());
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=root.join(format!("{backend}-{release}{}",std::env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);build.current_dir(&root).arg("build").arg(&entry)
            .args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let output=build.output().unwrap();assert!(output.status.success(),"{output:?}");
        assert_eq!(Command::new(exe).current_dir(&root).status().unwrap().code(),Some(0),"{backend} {release}");
    }}
}
#[test]
fn decimal_formatting_verifies_full_width_without_trust(){
    let entry=fixture("../examples/decimal_format/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert_std_sources(&check,&["std::clone","std::fmt","std::lib"]);
    let run=Command::new(env!("CARGO_BIN_EXE_hue")).arg("verify").arg(entry)
        .args(["--deny-trust","--deny-unchecked","--json"]).output().unwrap();
    assert!(run.status.success(),"{}",String::from_utf8_lossy(&run.stdout));
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn decimal_formatting_matches_external_integer_oracle(){
    let cli=PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let entry=fixture("../examples/decimal_format/main.hue");
    let nonce=std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root=std::env::temp_dir().join(format!("hue-decimal-native-{}-{nonce}",std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    let _cleanup=Cleanup(root.clone());
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=root.join(format!("{backend}-{release}{}",std::env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);build.current_dir(&root).arg("build").arg(&entry)
            .args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let run=build.output().unwrap();assert!(run.status.success(),"{run:?}");
        assert_eq!(Command::new(exe).current_dir(&root).status().unwrap().code(),Some(0),"{backend} {release}");
    }}
}

fn float_json_source()->String{
    let mut literals:Vec<String>=[
        "0","-0","0.0","-0.0","1","-1","0.1","-0.1","1.25","3.1415926535897932384626433832795028841971",
        "1.000000059604644775390625","1.00000005960464477539062500000000000000001",
        "1.00000005960464477539062499999999999999999","1.000000178813934326171875",
        "1.00000000000000011102230246251565404236316680908203125",
        "1.000000000000000111022302462515654042363166809082031250000001",
        "2.2250738585072014e-308","2.2250738585072011e-308","2.2250738585072012e-308",
        "4.9406564584124654e-324","2.4703282292062327e-324","2.4703282292062328e-324",
        "-2.4703282292062327e-324","1e-324","-1e-325","1.7976931348623157e308",
        "1.7976931348623158e308","1.7976931348623159e308","3.4028234663852886e38",
        "3.4028235677973366e38","3.4028235677973367e38","1.1754943508222875e-38",
        "1.401298464324817e-45","7.006492321624085e-46","7.006492321624086e-46",
        "1e9999999999999999999","-1e-9999999999999999999","0e999999999",
        "1E+2","-12.345E-67","9007199254740993","16777217","18446744073709551615",
    ].iter().map(|s|s.to_string()).collect();
    let mut rng=0x3299b78ce10b54a1u64;
    for i in 0..320{
        rng^=rng<<13;rng^=rng>>7;rng^=rng<<17;
        let sign=if rng&1==0{""}else{"-"};
        let whole=1+rng%9;let fraction=rng.rotate_left(17);
        let exponent=match i%4{0=>(rng%650)as i32-330,1=>(rng%96)as i32-49,2=>(rng%600)as i32-300,_=>(rng%16)as i32-8};
        literals.push(format!("{sign}{whole}.{fraction:020}e{exponent}"));
    }
    literals.extend([
        format!("1{}e-4089","1".repeat(4089)),
        format!("9{}e-4089","9".repeat(4089)),
        format!("2{}e-4413","4".repeat(4089)),
        format!("0.{}1e4090","0".repeat(4087)),
        "0".repeat(4097),
    ]);
    let mut source=String::from(r#"
use std::json::float::{parse_f64,parse_f32};
use std::simd::Simd;
fn expect(text:string,s64:i32,b64:u64,s32:i32,b32:u32)->bool{
    let a=parse_f64(text);let b=parse_f32(text);
    if a.status!=s64||b.status!=s32{return false;}
    let va:Simd<f64;1>=Simd::from_array([a.value]);
    let vb:Simd<f32;1>=Simd::from_array([b.value]);
    let a_bits=Simd::to_array(Simd::to_bits(va));
    let b_bits=Simd::to_array(Simd::to_bits(vb));
    a_bits[0]==b64&&b_bits[0]==b32
}
"#);
    let mut cases:Vec<(String,i32,u64,i32,u32)>=Vec::new();
    for text in literals{
        if text.len()>4096{cases.push((text,4,0,4,0));continue;}
        let a=text.parse::<f64>().unwrap();let b=text.parse::<f32>().unwrap();
        cases.push((text,if a.is_finite(){0}else{2},if a.is_finite(){a.to_bits()}else{0},if b.is_finite(){0}else{2},if b.is_finite(){b.to_bits()}else{0}));
    }
    for text in ["","-","+1","01","-01","00","1.","1e","1e+","1e-",".5","NaN","Infinity","0x1p2","1,2"," 1","1 ","1_0","--1","1.2.3"]{
        cases.push((text.to_owned(),1,0,1,0));
    }
    for (i,(text,s64,b64,s32,b32)) in cases.iter().enumerate(){
        source.push_str(&format!("fn case_{i}()->bool{{expect({text:?},{s64},{b64},{s32},{b32})}}\n"));
    }
    let groups=cases.len().div_ceil(24);
    for group in 0..groups{
        source.push_str(&format!("fn group_{group}()->bool{{\n"));
        for i in group*24..((group+1)*24).min(cases.len()){
            source.push_str(&format!("if !case_{i}(){{return false;}}\n"));
        }
        source.push_str("true}\n");
    }
    source.push_str("fn main()->i32{\n");
    for group in 0..groups{source.push_str(&format!("if !group_{group}(){{return {};}}\n",group+1));}
    source.push_str("0}\n");source
}
#[test]
fn json_float_parser_has_explicit_native_contract(){
    let nonce=std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let path=std::env::temp_dir().join(format!("hue-json-float-{}-{nonce}.hue",std::process::id()));
    fs::write(&path,float_json_source()).unwrap();
    let check=Session::default().check(&path,Settings::default());
    let _=fs::remove_file(path);
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn json_float_parser_matches_independent_rust_conversion(){
    let cli=PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let nonce=std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root=std::env::temp_dir().join(format!("hue-json-float-native-{}-{nonce}",std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    let _cleanup=Cleanup(root.clone());
    let entry=root.join("main.hue");fs::write(&entry,float_json_source()).unwrap();
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=root.join(format!("{backend}-{release}{}",std::env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);build.current_dir(&root).arg("build").arg(&entry)
            .args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let run=build.output().unwrap();assert!(run.status.success(),"{run:?}");
        assert_eq!(Command::new(exe).current_dir(&root).status().unwrap().code(),Some(0),"{backend} {release}");
    }}
}

#[test]
fn freestanding_full_std_discovery_keeps_generic_indices_and_core_time() {
    // An explicit development std override discovers the complete library;
    // unrelated hosted clock internals must not poison freestanding callers.
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src/lib.hue");
    for (relative, expected) in [
        ("pass/std_generic_indices.hue", None),
        ("pass/std_generic_try_get.hue", None),
        ("fail/std_freestanding_clock.hue", Some("HUE-R017")),
        ("fail/std_hosted_capability.hue", Some("HUE-R004")),
        ("fail/std_freestanding_last_index.hue", Some("HUE-M009")),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .env("HUE_STD_PATH", &library)
            .args(["check", "--json"])
            .arg(fixture(relative))
            .output().unwrap();
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        match expected {
            None => assert!(output.status.success(), "{relative}: {result}"),
            Some(code) => {
                assert!(!output.status.success(), "{relative}: accepted invalid program");
                assert!(result["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == code), "{relative}: {result}");
                if relative=="fail/std_freestanding_clock.hue" {
                    assert!(result["diagnostics"].as_array().unwrap().iter().any(|d|
                        d["code"]=="HUE-R017" && d["message"].as_str().is_some_and(|text|text.contains("provider 'Clock' has no implementation"))
                    ),"{relative}: {result}");
                }
            }
        }
    }
}
