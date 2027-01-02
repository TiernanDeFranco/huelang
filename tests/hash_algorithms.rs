use hue::{Session, Settings, native};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicUsize, Ordering}};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-hash-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&p).unwrap();Self(p)
    }
    fn source(&self,s:&str)->PathBuf{let p=self.0.join("main.hue");fs::write(&p,s).unwrap();p}
}
impl Drop for Scratch {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

fn murmur_ref(bytes:&[u8],seed:u32)->u32 {
    let mut h=seed;
    let mix=|k:u32|k.wrapping_mul(0xcc9e2d51).rotate_left(15).wrapping_mul(0x1b873593);
    let mut chunks=bytes.chunks_exact(4);
    for b in &mut chunks {
        h=(h^mix(u32::from_le_bytes(b.try_into().unwrap()))).rotate_left(13)
            .wrapping_mul(5).wrapping_add(0xe6546b64);
    }
    let tail=chunks.remainder();
    if !tail.is_empty(){let mut v=[0;4];v[..tail.len()].copy_from_slice(tail);h^=mix(u32::from_le_bytes(v));}
    h^=bytes.len() as u32;h^=h>>16;h=h.wrapping_mul(0x85ebca6b);
    h^=h>>13;h=h.wrapping_mul(0xc2b2ae35);h^(h>>16)
}
fn fnv_ref(bytes:&[u8])->u64 {
    bytes.iter().fold(0xcbf29ce484222325,|h,&x|(h^u64::from(x)).wrapping_mul(1099511628211))
}

fn hosted_fixture()->String {
    use std::fmt::Write;
    let data:Vec<u8>=(0..=255).collect();
    assert_eq!(murmur_ref(b"foo",0),0xf6a5c420);
    assert_eq!(murmur_ref(b"hello",0),0x248bfa47);
    assert_eq!(fnv_ref(b"foobar"),0x85944171f73967e8);
    // Independent official SMHasher MurmurHash3_x86_32 verification constant.
    let aggregate:Vec<u8>=(0..256).flat_map(|i|murmur_ref(&data[..i],256-i as u32).to_le_bytes()).collect();
    assert_eq!(murmur_ref(&aggregate,0),0xb0f57ee3);
    let mut s=String::from("use std::hash::{Fnv1a64,fnv1a64,Murmur3_32,murmur3_32_seeded,murmur3_32_word,murmur3_32_words};\n");
    for i in 0..=256 {
        let seed=if i==256 {u32::MAX}else{256-i as u32};
        let v=murmur_ref(&data[..i],seed);let f=fnv_ref(&data[..i]);let split=i/2;
        writeln!(s,"fn case_{i}()->bool {{let data:[u8;256]=[{}];let m=Murmur3_32::new({seed}).update(data[0..{split}]).update(data[0..0]).update(data[{split}..{i}]);let f=Fnv1a64::new().update(data[0..{split}]).update(data[{split}..{i}]);m.finish()=={v} && murmur3_32_seeded(data[0..{i}],{seed})=={v} && f.finish()=={f} && fnv1a64(data[0..{i}])=={f}}}",data.iter().map(u8::to_string).collect::<Vec<_>>().join(",")).unwrap();
    }
    for group in 0..17 {
        writeln!(s,"fn group_{group}()->bool {{ {} }}", (group*16..((group+1)*16).min(257)).map(|i|format!("case_{i}()")).collect::<Vec<_>>().join(" && ")).unwrap();
    }
    let words=[0u32,1,u32::MAX,0x01020304,0x80000000,0x7fffffff,0x12345678,42];
    let word_src=words.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let expected=words.iter().enumerate().map(|(i,w)|format!("out[{i}]=={} && murmur3_32_word({w})=={}",murmur_ref(&w.to_le_bytes(),0),murmur_ref(&w.to_le_bytes(),0))).collect::<Vec<_>>().join(" && ");
    writeln!(s,"fn batch()->bool {{let words:[u32;8]=[{word_src}];let mut out:[u32;8]=[0,0,0,0,0,0,0,0];let mut short:[u32;1]=[123];let mut empty:[u32;0]=[];if murmur3_32_words(&words,&mut short) || short[0]!=123 {{return false;}} if !murmur3_32_words(words[0..0],&mut empty) {{return false;}} if !murmur3_32_words(&words,&mut out) {{return false;}} {expected}}}").unwrap();
    writeln!(s,"fn main()->i32 {{if {} && batch() {{0}} else {{1}}}}",(0..17).map(|i|format!("group_{i}()")).collect::<Vec<_>>().join(" && ")).unwrap();
    s
}

#[test]
fn standard_vectors_stream_and_words_native() {
    let f=Scratch::new();let path=f.source(&hosted_fixture());
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let audit=Command::new(&cli).args(["verify","--clean","--audit","--deny-unchecked","--json"]).arg(&path).output().unwrap();
    assert!(audit.status.success(),"{}",String::from_utf8_lossy(&audit.stdout));
    let json:serde_json::Value=serde_json::from_slice(&audit.stdout).unwrap();
    assert_eq!(json["audit"]["summary"]["unchecked_sites"],0);
    for release in [false,true] {
        let exe=f.0.join(if cfg!(windows){"test.exe"}else{"test"});
        let mut cmd=Command::new(&cli);
        cmd.arg("build").arg(&path).args(["--backend","c","--clean","--jobs","2","--out"]).arg(&exe);
        if release {cmd.arg("--release");}
        let r=cmd.output().unwrap();
        assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        assert_eq!(Command::new(&exe).status().unwrap().code(),Some(0));
    }
}

#[test]
fn pure_hash_without_native_provider_firmware_emission() {
    let f=Scratch::new();
    let p=f.source(r#"#[target(freestanding)]
use std::hash::{Fnv1a64,Murmur3_32,murmur3_32_word};
fn main()->i32 {
    let bytes:[u8;3]=[102,111,111];
    let h=Murmur3_32::new(0).update_byte(102).update_byte(111).update_byte(111);
    let f=Fnv1a64::new().update_chunk(&bytes);
    if h.finish()!=4138058784 || f.finish()!=Fnv1a64::new().update_byte(102).update_byte(111).update_byte(111).finish(){return 1;}
    if murmur3_32_word(0)!=593689054 {return 2;}
    0
}"#);
    let mut session=Session::one_shot();
    session.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
    let check=session.check(&p,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.runtime_entry_summary().unwrap().independently_verified());
    let image=native::emit_firmware_c(&check,native::Optimizations::default()).unwrap();
    assert!(image.c_sources.is_empty()&&image.foreign_units.is_empty()&&image.links.is_empty());
    let units=image.units.join("\n");
    assert!(!units.contains("malloc(")&&!units.contains("hue_std_hash_"));
}
