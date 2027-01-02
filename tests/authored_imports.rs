use serde_json::{Value,json};
use std::{env,fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let p=env::temp_dir().join(format!("hue-authored-imports-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&p).unwrap(); Self(p)
    }
    fn write(&self,name:&str,source:&str)->PathBuf {
        let p=self.0.join(name);fs::write(&p,source).unwrap();p
    }
    fn run(&self,args:&[&str],ok:bool)->Value {
        let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
        let r=Command::new(cli).current_dir(&self.0).args(args).output().unwrap();
        assert_eq!(r.status.success(),ok,"{:?}",r);
        serde_json::from_slice(&r.stdout).unwrap_or_else(|e|panic!("{e}: {r:?}"))
    }
    fn target(&self) {
        self.write("gamepad.toml",r#"format=1
name="Gamepad"
arch="x86_64"
abi="sysv64"
data_layout="lp64-le"
os="linux"
environment="hosted"
backend="c"
capabilities=[]
features=["gamepad"]
entry="hue"
[toolchain]
cc="never-run"
linker="never-run"
"#);
    }
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn paths(r:&Value)->Vec<Value>{r["imports"].as_array().unwrap().iter().filter(|i|i["kind"]=="use").map(|i|i["path"].clone()).collect()}

#[test]
fn authored_graph_before_resolution_and_deterministic_leaf_locations() {
    let f=Fixture::new();
    let src=r#"// use fake::comment;
pub use alpha::{Thing as A, nested::{self as Sub, same}};
pkg use beta::same as B;
use unknown::*;
use C "missing.h";
use impl api::Contract for model::Record;
macro generate { () => { use fake::macro_tokens; } }
fn run() {
    let marker = "use fake::string;";
    use alpha::source as chosen;
    { use chosen::nested as C; use beta::same as local; }
}
"#;
    f.write("main.hue",src);
    // Invalid manifest and nonexistent dependencies cannot be consulted.
    f.write("hue.toml","not valid = []");
    let a=f.run(&["imports","main.hue","--json"],true);
    assert_eq!(a,f.run(&["imports","main.hue","--format","json"],true));
    assert_eq!(a["schema"],1); assert_eq!(a["resolution"],"not_performed");
    assert_eq!(a["macro_expansion"],"not_performed");
    assert_eq!(paths(&a),vec![json!(["alpha","Thing"]),json!(["alpha","nested"]),json!(["alpha","nested","same"]),json!(["beta","same"]),json!(["unknown","*"]),json!(["alpha","source"]),json!(["chosen","nested"]),json!(["beta","same"])]);
    let items=a["imports"].as_array().unwrap();
    assert_eq!(items[0]["alias"],"A");assert_eq!(items[0]["visibility"],"export");
    assert_eq!(items[1]["alias"],"Sub");assert_eq!(items[3]["visibility"],"package");
    assert_eq!(items[4]["binding"],Value::Null);
    assert_eq!(items[5]["kind"],"c_import");assert_eq!(items[5]["file"],"missing.h");
    assert_eq!(items[6]["kind"],"use_impl");assert_eq!(items[6]["trait"],"api::Contract");
    assert_eq!(items[6]["receiver"],"model::Record");
    assert_eq!(items[7]["scope"],"block");assert_eq!(items[7]["alias"],"chosen");
    assert_eq!(items[8]["alias"],"C");assert_eq!(items[8]["namespace_candidates"],json!(["value","macro"]));
    for i in items {
        let start=i["span"]["start"].as_u64().unwrap() as usize; let end=i["span"]["end"].as_u64().unwrap() as usize;
        assert!(end>start && end<=src.len() && src.is_char_boundary(start) && src.is_char_boundary(end));
        assert_eq!(i["location"]["path"],"main.hue");
        assert!(i["location"]["line"].as_u64().unwrap()>0);
    }
    assert!(!a.to_string().contains("$scope_import_"));
}

#[test]
fn projection_gates_module_and_lexical_imports_and_root_directives() {
    let f=Fixture::new();f.target();
    f.write("main.hue",r#"
#[target(Windows)] use windows_only;
#[target(Linux)] { use linux_only; }
#[target(Gamepad)] use custom;
#[feature(gamepad)] use feature_enabled;
#[feature(!gamepad)] use feature_disabled;
fn run() {
    #[target(Windows)] { use inactive::name; }
    #[target(Linux)] { use live::name as n; }
    #[feature(gamepad)] { use active::feature; }
    #[feature(!gamepad)] { use inactive::feature; }
}
"#);
    let r=f.run(&["imports","main.hue","--target","gamepad.toml","--json"],true);
    assert_eq!(r["projection"]["os"],"linux");assert_eq!(r["projection"]["target_name"],"Gamepad");
    assert_eq!(r["projection"]["features"],json!(["gamepad"]));
    assert_eq!(paths(&r),vec![json!(["linux_only"]),json!(["custom"]),json!(["feature_enabled"]),json!(["live","name"]),json!(["active","feature"])]);
    f.write("free.hue",r#"
#[target(Hosted)] use hosted;
#[target(Freestanding)] use free;
#[target(freestanding)]
fn main()->i32 {0}
"#);
    let r=f.run(&["imports","free.hue","--json"],true);
    assert_eq!(r["projection"]["environment"],"freestanding");assert_eq!(r["projection"]["os"],"none");
    assert_eq!(paths(&r),vec![json!(["free"])]);
}

#[test]
fn staged_rollback_and_shader_projection_keep_only_active_scoped_imports() {
    let f=Fixture::new();f.target();
    f.write("main.hue",r#"
fn run() {
    #if target_feature("gamepad") { use game::pad as input; }
    #else { use game::keyboard as input; }
    #if false { use never::name; }
    #if target_shader_backend("metal") { use shader::metal; }
    #else { use shader::vulkan; }
}
"#);
    for (backend,expected) in [("metal","metal"),("vulkan","vulkan")] {
        let r=f.run(&["imports","main.hue","--target","gamepad.toml","--shader-backend",backend,"--json"],true);
        assert_eq!(r["projection"]["shader_backend"],backend);
        assert_eq!(paths(&r),vec![json!(["game","pad"]),json!(["shader",expected])]);
    }
    let r=f.run(&["imports","main.hue","--json"],true);
    let shader=r["projection"]["shader_backend"].as_str().unwrap();
    assert_eq!(paths(&r),vec![json!(["game","keyboard"]),json!(["shader",shader])]);
}

#[test]
fn parse_recovery_never_emits_partial_imports() {
    let f=Fixture::new();
    for src in ["use before::Thing; use malformed::{A, B; fn main(){}",
        "use before::Thing; fn main(){use malformed::;}",
        "use before::Thing; use bad::* as nope;",
        "use before::Thing; let this_is_not_a_declaration=0;",
        "use before::Thing; fn main(){ let x = \"unterminated; }"] {
        f.write("main.hue",src);
        let r=f.run(&["imports","main.hue","--json"],false);
        assert_eq!(r["ok"],false);assert_eq!(r["imports"],json!([]));assert!(!r["diagnostics"].as_array().unwrap().is_empty());
    }
}

#[test]
fn ordinary_symbols_still_resolve_and_classify_names() {
    let f=Fixture::new();
    f.write("one.hue","pub fn same()->i32 {7} pub macro same { () => { 8 } }");
    f.write("main.hue","use one::same; fn main()->i32 {same()+#same[]}");
    let r=f.run(&["imports","main.hue","--json"],true);
    assert_eq!(paths(&r),vec![json!(["one","same"])]);
    assert_eq!(r["imports"][0]["namespace_candidates"],json!(["value","macro"]));
    let r=f.run(&["symbols","main.hue","--json","--clean"],true);
    assert_eq!(r["diagnostics"],json!([]));assert!(r["symbols"].as_array().unwrap().len()>0);
}

fn batch(f:&Fixture,names:&[String],ok:bool,extra:&[&str])->Value {
    fs::write(f.0.join("batch.json"),serde_json::to_vec(names).unwrap()).unwrap();
    let mut args=vec!["imports","--files-list","batch.json","--json"];
    args.extend_from_slice(extra);
    f.run(&args,ok)
}
fn row_without_batch_fields(row:&Value)->Value {
    let mut row=row.clone();
    row.as_object_mut().unwrap().remove("content_sha256").unwrap();
    row.as_object_mut().unwrap().remove("canonical_source").unwrap();
    row
}

#[test]
fn batch_rows_preserve_single_reports_order_and_exact_byte_digests() {
    use sha2::{Sha256,Digest};
    let f=Fixture::new();f.target();f.write("hue.toml","invalid manifest cannot be consulted = []");
    let mut names=Vec::new();
    for i in (0..64).rev() {
        let name=format!("script-{i}.hue");
        let src=format!("// caf\u{e9} \r\nuse absent::{{Same as Alias, group::other}};\r\n#[feature(gamepad)] use input::pad;\r\nfn test() {{use absent::local as local; #if false {{use never::phantom;}}}}\r\n");
        f.write(&name,&src);
        names.push(name);
    }
    for n in [1,64] {
        let r=batch(&f,&names[..n],true,&["--target","gamepad.toml"]);
        assert_eq!(r["schema"],1);assert_eq!(r["ok"],true);assert_eq!(r["diagnostics"],json!([]));
        let rows=r["files"].as_array().unwrap();assert_eq!(rows.len(),n);
        for (row,name) in rows.iter().zip(&names[..n]) {
            assert_eq!(&row["source"],name);
            assert_eq!(row["content_sha256"],format!("{:x}",Sha256::digest(fs::read(f.0.join(name)).unwrap())));
            assert_eq!(row["canonical_source"],json!(fs::canonicalize(f.0.join(name)).unwrap()));
            let one=f.run(&["imports",name,"--json","--target","gamepad.toml"],true);
            assert_eq!(row_without_batch_fields(row),one);
        }
        assert_eq!(r,batch(&f,&names[..n],true,&["--target","gamepad.toml"]));
    }
    let before=batch(&f,&names[..1],true,&[]);
    f.write(&names[0],"use updated::source;\n");
    let after=batch(&f,&names[..1],true,&[]);
    assert_ne!(before["files"][0]["content_sha256"],after["files"][0]["content_sha256"]);
    assert_eq!(paths(&after["files"][0]),vec![json!(["updated","source"])]);
}

#[test]
fn batch_fails_closed_on_invalid_duplicate_missing_and_unsafe_sources() {
    let f=Fixture::new();f.write("good.hue","use absent::thing;");
    fs::create_dir(f.0.join("sub")).unwrap();
    fs::create_dir(f.0.join("directory.hue")).unwrap();
    fs::write(f.0.join("encoding.hue"),[0xff,0xfe]).unwrap();
    f.write("malformed.hue","use before::Thing; fn main(){use malformed::;}");
    f.write("other.hue","use distinct::thing;");
    let names_one=vec!["good.hue".to_string()];
    let absolute=f.0.join("good.hue").to_str().unwrap().to_owned();
    let mut failures=vec![
        vec![],vec!["good.hue".to_string();4097],
        vec!["good.hue".to_string(),"good.hue".to_string()],
        vec!["good.hue".to_string(),"sub/../good.hue".to_string()],
        vec!["good.hue".to_string(),absolute],
        vec!["good.hue".to_string(),"missing.hue".to_string()],
        vec!["good.hue".to_string(),"directory.hue".to_string()],
        vec!["good.hue".to_string(),"encoding.hue".to_string()],
        vec!["good.hue".to_string(),"malformed.hue".to_string()],
        vec!["good.hue".to_string(),"other.txt".to_string()],
        vec!["good.hue".to_string(),"bad\0.hue".to_string()],
    ];
    #[cfg(windows)] failures.push(vec!["good.hue".to_string(),"GOOD.hue".to_string()]);
    #[cfg(unix)] {
        std::os::unix::fs::symlink(f.0.join("good.hue"),f.0.join("alias.hue")).unwrap();
        failures.push(vec!["good.hue".to_string(),"alias.hue".to_string()]);
    }
    for paths in failures {
        let bad=batch(&f,&paths,false,&[]);
        assert_eq!(bad["files"],json!([]));assert_eq!(bad["ok"],false);
        assert_eq!(bad["diagnostics"].as_array().unwrap().len(),1);
        assert_eq!(bad,batch(&f,&paths,false,&[]));
    }
    for duplicate in ["good.hue","sub/../good.hue"] {
        let bad=batch(&f,&["good.hue".into(),duplicate.into()],false,&[]);
        assert_eq!(bad["diagnostics"][0]["index"],1);
        assert!(bad["diagnostics"][0]["message"].as_str().unwrap().contains("Duplicate canonical"));
    }
    #[cfg(windows)] if f.0.join("GOOD.hue").is_file() {
        let bad=batch(&f,&["good.hue".into(),"GOOD.hue".into()],false,&[]);
        assert!(bad["diagnostics"][0]["message"].as_str().unwrap().contains("Duplicate canonical"));
    }
    for text in ["{}", "[null]", "[7]", r#"["good.hue",]"#, "not json"] {
        f.write("batch.json",text);
        let bad=f.run(&["imports","--files-list","batch.json","--json"],false);
        assert_eq!(bad["files"],json!([]));assert_eq!(bad["ok"],false);
    }
    let bad=batch(&f,&names_one,false,&["--target","missing.toml"]);
    assert_eq!(bad["files"],json!([]));assert_eq!(bad["diagnostics"][0]["code"],"HUE-TARGET001");
}

#[test]
fn batch_admission_budgets_do_not_return_partial_metadata() {
    let f=Fixture::new();
    f.write("good.hue","use unknown::thing;");
    f.write("oversize.hue",&" ".repeat(2*1024*1024+1));
    let bad=batch(&f,&["good.hue".into(),"oversize.hue".into()],false,&[]);
    assert_eq!(bad["files"],json!([]));assert!(bad["diagnostics"][0]["message"].as_str().unwrap().contains("limit"));
    // Individually short source but a long grouped-use source line would
    // otherwise be repeated in each imported leaf's location. The collector
    // must stop before retaining an oversized metadata array.
    let group = (0..8000).map(|i| format!("name{i}")).collect::<Vec<_>>().join(",");
    f.write("dense.hue",&format!("use unknown::{{{group}}};"));
    let bad=batch(&f,&["good.hue".into(),"dense.hue".into()],false,&[]);
    assert_eq!(bad["files"],json!([]));
    assert!(bad["diagnostics"][0]["message"].as_str().unwrap().contains("budget"));
}
