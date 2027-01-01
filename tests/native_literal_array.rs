use hue::{Session, Settings, native};
use std::{fs, path::PathBuf, process::Command, time::SystemTime};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir=std::env::temp_dir().join(format!("hue-native-literal-array-{}-{stamp}",std::process::id()));
        fs::create_dir(&dir).unwrap();
        let literals=(0..2048).map(|i|(i%251).to_string()).collect::<Vec<_>>().join(",");
        let wide=(0..128).map(|i|if i%2==0{"18446744073709551615"}else{"0"}).collect::<Vec<_>>().join(",");
        let side=std::iter::once("bump(p)").chain(std::iter::repeat_n("0",127)).collect::<Vec<_>>().join(",");
        let checks=(0..2048).step_by(64).map(|i|format!("if !check_chunk(&a,&b,{i}){{return 2;}}")).collect::<Vec<_>>().join("\n");
        let source=format!(r#"
fn words()->[u32;2048]{{[{literals}]}}
fn wide()->[u64;128]{{[{wide}]}}
fn bump(p:&mut u32)->u32{{*p=42;7}}
fn nonliteral(p:&mut u32)->[u32;128]{{[{side}]}}
fn check_chunk(a:&[u32;2048],b:&[u32;2048],start:usize)->bool req:[start<=1984]{{
    for j in 0..64 {{let i=start+j; if i!=0 && (a[i]!=u32(i%251) || b[i]!=u32(i%251)){{return false;}}}} true
}}
fn main()->i32{{
    let mut a=words();
    let b=words();
    a[0]=999;
    if b[0]!=0 || a[0]!=999{{return 1;}}
    {checks}
    let w=wide();
    if w[0]!=18446744073709551615 || w[127]!=0{{return 3;}}
    let mut x:u32=0;
    let c=nonliteral(&mut x);
    if x!=42 || c[0]!=7 || c[127]!=0{{return 4;}}
    let small:[u32;2]=[1,2];
    if small[0]!=1 || small[1]!=2{{return 5;}}
    0
}}
"#);
        fs::write(dir.join("main.hue"),source).unwrap();
        Self(dir)
    }
}
impl Drop for Fixture {
    fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}
}
#[test]
fn c_large_unsigned_literals_use_const_templates_and_preserve_fallback() {
    let f=Fixture::new();
    let checked=Session::one_shot().check(&f.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let emitted=native::emit_c(&checked,1,native::Optimizations::default()).unwrap().units.join("\n");
    assert_eq!(emitted.lines().filter(|l|l.contains("static const")&&l.contains("hue_array_literal_")).count(),2);
    assert!(emitted.contains("UINT64_C(18446744073709551615)"));
    assert!(!emitted.contains(".items[2047] ="));
    assert!(emitted.contains(".items[127] ="),"nonliteral fallback must still initialize all elements");
}
#[test]
#[ignore="requires native Hue C toolchain"]
fn c_large_unsigned_literals_match_runtime_oracle() {
    let f=Fixture::new();
    for profile in ["dev","release"]{
        let exe=f.0.join(if cfg!(windows){format!("{profile}.exe")}else{profile.into()});
        let mut cmd=Command::new(env!("CARGO_BIN_EXE_hue"));
        cmd.arg("build").arg(f.0.join("main.hue")).args(["--backend","c","--out"]).arg(&exe);
        if profile=="release"{cmd.arg("--release");}
        let output=cmd.output().unwrap();
        assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
        assert!(Command::new(exe).status().unwrap().success());
    }
}
