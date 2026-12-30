use hue::{Session,Settings,native};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
    fn new(s:&str)->Self {
        static N:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-inline-key-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();fs::write(path.join("main.hue"),s).unwrap();Self(path)
    }
    fn update(&self,s:&str){fs::write(self.0.join("main.hue"),s).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const GROW:&str=include_str!("fixtures/generic_string_keys.hue");
const FIXED:&str=include_str!("fixtures/inline_string_fixed_keys.hue");
#[test]
fn typed_collections_select_inline_utf8_policy_without_manual_witness() {
    let f=Fixture::new(GROW);let mut session=Session::default();let c=f.check(&mut session);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&c,true,false).is_ok());
    f.update(&GROW.replace("let c=InlineString<16>::from","let c=InlineString<32>::from"));
    assert!(!f.check(&mut session).diagnostics.is_empty());
    f.update(GROW);assert!(f.check(&mut session).diagnostics.is_empty());
}
#[test]
fn fixed_inline_keys_and_derived_records_emit_without_heap_or_foreign_dependencies() {
    let f=Fixture::new(FIXED);let mut session=Session::one_shot();
    session.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
    let c=f.check(&mut session);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let program=native::emit_firmware_c(&c,native::Optimizations::default()).unwrap();
    assert!(program.foreign_units.is_empty()&&program.links.is_empty()&&program.c_sources.is_empty());
    let emitted=program.header+&program.units.join("\n");
    for forbidden in ["malloc(","realloc(","calloc(","free("]{
        assert!(!emitted.contains(forbidden),"unexpected {forbidden}");
    }
}

#[test]
fn typed_inline_key_byte_oracles_across_capacities() {
    for source in [
        include_str!("fixtures/inline_key_oracle_1.hue"),
        include_str!("fixtures/inline_key_oracle_16.hue"),
        include_str!("fixtures/inline_key_oracle_64.hue"),
    ] {
        let fixture = Fixture::new(source);
        let mut session = Session::one_shot();
        let check = fixture.check(&mut session);
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        assert!(native::emit(&check).is_ok());
        #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
        assert!(native::emit_cranelift(&check,true,false).is_ok());
    }
}
#[test]
fn standalone_inline_keys_discover_inferred_and_derived_trait_receivers() {
    let source=include_str!("fixtures/direct_inline_key.hue");
    let fixture=Fixture::new(source);
    let mut session=Session::default();
    let check=fixture.check(&mut session);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,true,false).is_ok());
    // Early receiver discovery must never establish Option presence.
    fixture.update(&source.replace("if x==None||y==None||z==None||d==None{return 1;}",""));
    assert!(!fixture.check(&mut session).diagnostics.is_empty());
    fixture.update(source);
    assert!(fixture.check(&mut session).diagnostics.is_empty());
}