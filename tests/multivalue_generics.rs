use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/multivalue_generics")
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-multivalue-generic-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        for file in ["main.hue", "matrix.hue"] {
            fs::copy(example().join(file), p.join(file)).unwrap();
        }
        Self(p)
    }
    fn request(&self, cmd: &str, opts: &[&str], ok: bool) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&self.0)
            .arg(cmd)
            .args(["main.hue", "--json"])
            .args(opts)
            .output()
            .unwrap();
        let r: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), ok, "{r}");
        r
    }
    fn source(&self, file: &str, text: &str) {
        fs::write(self.0.join(file), text).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn explicit_and_inferred_dimensions_preserve_layout_and_proof() {
    let f = Fixture::new();
    let r = f.request(
        "verify",
        &["--audit", "--deny-trust", "--deny-unchecked"],
        true,
    );
    assert_eq!(r["status"], "VERIFIED");
    let ir = f.request("ir", &["--optimized"], true);
    for key in [
        "transpose_flat::<2,3>",
        "transpose_flat::<3,2>",
        "corner::<2,3>",
    ] {
        assert!(ir["ir"].as_str().unwrap().contains(key), "{key}");
    }
}

#[test]
fn wrong_arity_mismatched_shapes_and_arithmetic_are_rejected() {
    let f = Fixture::new();
    let matrix = fs::read_to_string(example().join("matrix.hue")).unwrap();
    let main = fs::read_to_string(example().join("main.hue")).unwrap();
    for (old, new) in [
        ("transpose_flat::<2,3>(input)", "transpose_flat::<2>(input)"),
        (
            "transpose_flat::<2,3>(input)",
            "transpose_flat::<2,3,4>(input)",
        ),
        (
            "transpose_flat::<2,3>(input)",
            "transpose_flat::<3,2>(input)",
        ),
        ("corner(&input,1,2)", "corner(&input,2,2)"),
        ("area::<2,3>()", "area::<0,3>()"),
    ] {
        f.source("main.hue", &main.replace(old, new));
        f.request("verify", &[], false);
    }
    f.source("main.hue", &main);
    for extent in [
        "Rows * Cols * 1000",
        "Rows / (Cols - Cols)",
        "Rows * Missing",
    ] {
        f.source("matrix.hue", &matrix.replace("Rows * Cols", extent));
        let r = f.request("verify", &[], false);
        assert!(r["diagnostics"].to_string().contains("extent"));
    }
    f.source(
        "matrix.hue",
        &matrix.replace("pub fn transpose_flat", "fn transpose_flat"),
    );
    f.request("verify", &[], false);
    f.source("main.hue","fn same<T:Copy; N>(matrix:[[T;N];N])->T {matrix[0][0]} fn main()->i32 {let a:[[i32;3];2]=[[1,2,3],[4,5,6]]; same(a)}");
    let r = f.request("verify", &[], false);
    assert!(
        r["diagnostics"]
            .to_string()
            .contains("conflicting inferred extents")
    );
}

#[test]
fn warm_equal_total_shape_edit_rechecks_independent_dimensions() {
    use hue::{Session, Settings};
    let f = Fixture::new();
    let source = r#"
        fn get<T:Copy; Rows,Cols>(a:&[[T;Cols];Rows],row:usize,col:usize)->T
        req:[row<Rows,col<Cols] {a[row][col]}
        fn main()->i32 {let a:[[i32;3];2]=[[1,2,3],[4,5,6]]; get(&a,1,2)}
    "#;
    f.source("main.hue", source);
    let path = f.0.join("main.hue");
    let mut session = Session::default();
    assert!(
        session
            .check(&path, Settings::default())
            .diagnostics
            .is_empty()
    );
    let warm = session.check(&path, Settings::default());
    assert!(warm.diagnostics.is_empty());
    assert_eq!(warm.cache.misses, 0);
    f.source(
        "main.hue",
        &source.replace(
            "[[i32;3];2]=[[1,2,3],[4,5,6]]",
            "[[i32;2];3]=[[1,2],[3,4],[5,6]]",
        ),
    );
    let changed = session.check(&path, Settings::default());
    let clean = Session::default().check(&path, Settings::default());
    assert_eq!(changed.diagnostics, clean.diagnostics);
    assert!(
        changed.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        changed.diagnostics
    );
}

#[test]
fn standard_single_capacity_constructor_does_not_ignore_extra_values() {
    let f = Fixture::new();
    f.source("main.hue","use std::string::inline::InlineString; fn main() { let bad: Option<InlineString<8,9>> = InlineString::<8,9>::from(\"hi\"); }");
    f.request("verify", &[], false);
}

#[test]
#[ignore = "requires portable native Hue CLI"]
fn multivalue_native_both_backends() {
    let f = Fixture::new();
    let cli = PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("portable CLI"));
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let path =
                f.0.join(format!("{backend}-{release}{}", env::consts::EXE_SUFFIX));
            let mut cmd = Command::new(&cli);
            cmd.current_dir(&f.0)
                .args(["build", "main.hue", "--backend", backend, "--out"])
                .arg(&path)
                .arg("--json");
            if release {
                cmd.arg("--release");
            }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(Command::new(path).status().unwrap().code(), Some(0));
        }
    }
}

#[test]
fn infer_multiple_dimensions_from_later_arguments_without_reevaluation() {
    let f=Fixture::new();
    let source=include_str!("../examples/multivalue_arguments/main.hue");
    f.source("main.hue",source);
    let verified=f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    assert_eq!(verified["status"],"VERIFIED");
    let ir=f.request("ir",&["--optimized"],true);
    for name in ["choose::<2,3>","choose::<3,2>","ends::<2,4>"] {
        assert!(ir["ir"].as_str().unwrap().contains(name),"missing {name}");
    }
    f.source("main.hue", "fn same<T:Copy;N>(tag:u8,a:&[T;N],b:&[T;N])->T{a[0]} fn main()->i32 {let a=[1,2];let b=[3,4,5];same(1,&a,&b)}");
    let rejected=f.request("verify",&[],false);
    assert!(rejected["diagnostics"].to_string().contains("conflicting inferred extents"));
    f.source("main.hue",source);
    let path=f.0.join("main.hue");
    let mut session=hue::Session::default();
    let checked=session.check(&path,hue::Settings::default());
    assert!(checked.diagnostics.is_empty());
    f.source("main.hue",&source.replace("let long:[u8;4]=[21,22,23,24]", "let long:[u8;5]=[21,22,23,24,25]").replace("pair.1!=24 || pair.2!=6","pair.1!=25 || pair.2!=7"));
    let edited=session.check(&path,hue::Settings::default());
    assert!(edited.diagnostics.is_empty(),"{:#?}",edited.diagnostics);
}

#[test]
fn mixed_explicit_types_and_values_select_checked_generic_instances() {
    let f=Fixture::new();
    let source=include_str!("../examples/mixed_generics/main.hue");
    f.source("main.hue",source);
    f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    for (old,new) in [
        ("fill::<u16;3>(7)","fill::<u16,u8;3>(7)"),
        ("fill::<u16;3>(7)","fill::<@u16;3>(7)"),
        ("first::<[i32;2];2>([[1,2],[3,4]])","first::<[i32;3];2>([[1,2],[3,4]])"),
        ("extent_with_type::<u32;2,3>()","extent_with_type::<u32;2>()"),
    ] {
        f.source("main.hue",&source.replace(old,new));
        f.request("verify",&[],false);
    }
    f.source("main.hue",source);
    let path=f.0.join("main.hue");
    let mut session=hue::Session::default();
    assert!(session.check(&path,hue::Settings::default()).diagnostics.is_empty());
    f.source("main.hue",&source.replace("fill::<u16;3>(7)","fill::<u32;3>(7)"));
    assert!(session.check(&path,hue::Settings::default()).diagnostics.is_empty());
}

#[test]
fn computed_array_shape_inference_requires_unique_solutions() {
    let f=Fixture::new();
    let source=include_str!("../examples/inferred_extents/main.hue");
    f.source("main.hue",source);
    f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    let ir=f.request("ir",&["--optimized"],true);
    for name in ["half::<3>","tail::<4,2>","intersect::<5>","chain::<4,2,3>"] {
        assert!(ir["ir"].as_str().unwrap().contains(name),"missing {name}");
    }
    for bad in [
        "fn f<T:Copy;N>(a:&[T;N/2])->usize{N} fn main()->usize{let a=[1,2]; f(&a)}",
        "fn f<T:Copy;N>(a:&[T;N*2])->usize{N} fn main()->usize{let a=[1,2,3]; f(&a)}",
        "fn f<T:Copy;N,M>(a:&[T;N+M])->usize{N} fn main()->usize{let a=[1,2,3]; f(&a)}",
        "fn f<T:Copy;N>(a:&[T;N],b:&[T;N*2])->usize{N} fn main()->usize{let a=[1,2];let b=[3,4,5]; f(&a,&b)}",
    ] {
        f.source("main.hue", bad);
        f.request("verify",&[],false);
    }
    f.source("main.hue",source);
    let path=f.0.join("main.hue");
    let mut session=hue::Session::default();
    assert!(session.check(&path,hue::Settings::default()).diagnostics.is_empty());
    f.source("main.hue",&source.replace("let a:[i32;6]=[1,2,3,4,5,6]", "let a:[i32;8]=[1,2,3,4,5,6,7,8]"));
    let warm=session.check(&path,hue::Settings::default());
    let cold=hue::Session::default().check(&path,hue::Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);
}

#[test]
fn user_capacity_records_specialize_nominal_storage() {
    let f=Fixture::new();
    let source=include_str!("../examples/capacity_records/main.hue");
    f.source("main.hue",source);
    f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    for (old,new) in [
        ("Buffer<u8;4>=Buffer","Buffer<u8;3>=Buffer"),
        ("Buffer<i32;3>=Buffer","Buffer<i32;0>=Buffer"),
        ("Workspace<2>=Workspace","Workspace<3>=Workspace"),
        ("let a:Buffer<i32;3>=Buffer","let a=Buffer"),
    ] {
        f.source("main.hue",&source.replace(old,new));
        f.request("verify",&[],false);
    }
}

#[test]
fn capacity_record_identity_and_warm_imports_are_exact() {
    let f=Fixture::new();
    f.source("storage.hue","pub struct Buffer<T; N>{pub data:[T;N]}");
    let src="use storage::Buffer; fn main()->i32 {let a:Buffer<i32;3>=Buffer{data:[1,2,3]}; a.data[2]}";
    f.source("main.hue",src);
    f.request("verify",&[],true);
    let path=f.0.join("main.hue");
    let mut session=hue::Session::default();
    assert!(session.check(&path,hue::Settings::default()).diagnostics.is_empty());
    f.source("storage.hue","pub struct Buffer<T; N>{pub data:[T;N+1]}");
    let warm=session.check(&path,hue::Settings::default());
    let cold=hue::Session::default().check(&path,hue::Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(!warm.diagnostics.is_empty());
    f.source("main.hue","struct Bad<T;T>{tag:u8} fn main(){}");
    f.request("verify",&[],false);
    f.source("main.hue","struct Bad<;N>{tag:u8,tag:u8} fn main(){}");
    f.request("verify",&[],false);
    f.source("main.hue","struct Phantom<; N>{tag:u8} fn main(){ let a:Phantom<1>=Phantom{tag:1}; let b:Phantom<2>=a; }");
    f.request("verify",&[],false);
    f.source("main.hue","#[invariant(tag <= N)] struct Guard<;N>{tag:usize} fn main()->usize{let a:Guard<3>=Guard{tag:3}; a.tag}");
    f.request("verify",&[],true);
    f.source("main.hue","#[invariant(tag <= N)] struct Guard<;N>{tag:usize} fn main()->usize{let a:Guard<3>=Guard{tag:4}; a.tag}");
    f.request("verify",&[],false);
}

#[test]
fn symbolic_capacity_types_forward_and_specialize_nested_records() {
    let f=Fixture::new();
    let source=include_str!("../examples/symbolic_capacity/main.hue");
    f.source("main.hue",source);
    f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    for (old,new) in [
        ("let c:Buffer<u16;1+2>", "let c:Buffer<u16;1+3>"),
        ("N*2>(x)", "N*0>(x)"),
        ("second:Buffer<T;N*2>", "second:Buffer<T;N+2>"),
        ("last::<u16;6>", "last::<u16;5>"),
    ] {
        f.source("main.hue",&source.replace(old,new));
        f.request("verify",&[],false);
    }
    f.source("main.hue","struct Loop<;N>{child:Loop<;N>} fn main(){ let a:Loop<2>; }");
    f.request("verify",&[],false);
    f.source("main.hue","struct B<T;N>{data:[T;N]} fn main(){let n=2;let x:B<i32;n>=B{data:[1,2]};}");
    f.request("verify",&[],false);
    f.source("main.hue",source);
    let path=f.0.join("main.hue");
    let mut session=hue::Session::default();
    assert!(session.check(&path,hue::Settings::default()).diagnostics.is_empty());
    f.source("main.hue",&source.replace("second:Buffer<T;N*2>", "second:Buffer<T;N+2>"));
    let warm=session.check(&path,hue::Settings::default());
    let cold=hue::Session::default().check(&path,hue::Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(!warm.diagnostics.is_empty());
}

#[test]
fn infer_capacity_values_from_exact_nominal_argument_records() {
    let f=Fixture::new();
    let source=include_str!("../examples/inferred_capacity_records/main.hue");
    f.source("main.hue",source);
    f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    f.source("main.hue",&source.replace("struct V<;N>{tag:usize}","struct V<;N>{tag:usize} struct Other<;N>{tag:usize}").replace("let v:V<5>=V","let v:Other<5>=Other"));
    f.request("verify",&[],false);
    f.source("main.hue", "struct B<T;N>{data:[T;N]} fn same<T:Copy;N>(a:&B<T;N>,b:&[T;N])->usize{N} fn main()->usize{let a:B<i32;2>=B{data:[1,2]};let b=[1,2,3];same(&a,&b)}");
    let rejected=f.request("verify",&[],false);
    assert!(rejected["diagnostics"].to_string().contains("conflicting inferred extents"));
    f.source("main.hue",source);
    let path=f.0.join("main.hue");
    let mut session=hue::Session::default();
    assert!(session.check(&path,hue::Settings::default()).diagnostics.is_empty());
    f.source("main.hue",&source.replace("let v:V<5>","let v:V<6>").replace("size(&v)!=5","size(&v)!=6"));
    let warm=session.check(&path,hue::Settings::default());
    let cold=hue::Session::default().check(&path,hue::Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);
    let optimized=f.request("ir",&["--optimized"],true);
    assert!(optimized["ir"].as_str().unwrap().contains("size::<6>"));
}

#[test]
fn inherent_methods_select_exact_capacity_specialization() {
    let f=Fixture::new();
    let source=include_str!("../examples/capacity_methods/main.hue");
    f.source("main.hue",source);
    f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    for (old,new) in [
        ("a.get(3)","a.get(4)"),
        ("impl Buffer<u8;3>","impl Buffer<u8;4>"),
        ("Workspace<4>::new()","Workspace<5>::new()"),
        ("impl<T> Buffer<T;4>","impl<T> Buffer<T>"),
    ] {
        f.source("main.hue",&source.replace(old,new));
        f.request("verify",&[],false);
    }
}

#[test]
fn capacity_generic_inherent_impl_specializes_methods_and_contracts() {
    let f=Fixture::new();
    let source=include_str!("../examples/generic_capacity_impl/main.hue");
    f.source("main.hue",source);
    f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    for (old,new) in [
        ("a.get(2)","a.get(3)"),
        ("impl<T;N> Buffer<T;N>","impl<T;N> Buffer<T;N*2>"),
        ("fn len(&self)->usize {N}","fn len(&self)->usize {let N=1;N}"),
        ("fn other(&self,other:&Buffer<T;N>)","fn other(&self,other:&Buffer<T;N*2>)"),
    ] {
        f.source("main.hue",&source.replace(old,new));
        f.request("verify",&[],false);
    }
    f.source("main.hue",&format!("{source}\nimpl<T> Buffer<T;3> {{ fn len(&self)->usize{{3}} }}"));
    f.request("verify",&[],false);
    f.source("main.hue","struct B<T;N>{data:[T;N]} impl<T;N> B<;N>{fn len(&self)->usize{N}} fn main(){}");
    f.request("verify",&[],false);
    f.source("main.hue",source);
    let path=f.0.join("main.hue");
    let mut session=hue::Session::default();
    assert!(session.check(&path,hue::Settings::default()).diagnostics.is_empty());
    f.source("main.hue",&source.replace("let v=Counter<7>::new()","let v=Counter<9>::new()").replace("v.value()!=7","v.value()!=9"));
    let warm=session.check(&path,hue::Settings::default());
    let cold=hue::Session::default().check(&path,hue::Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);
    f.source("main.hue",&source.replace("req:[index<N]","req:[index+1<N]"));
    let rejected=session.check(&path,hue::Settings::default());
    assert!(!rejected.diagnostics.is_empty());
}

#[test]
fn mixed_object_slice_interfaces_require_full_disjoint_extents() {
    let f=Fixture::new();
    let source=include_str!("../examples/disjoint_object_slice/main.hue");
    f.source("main.hue",source);
    f.request("verify",&["--deny-trust","--deny-unchecked"],true);
    for (old,new) in [
        ("req:[Disjoint(self,1,bytes,bytes.len())]","req:[Disjoint(self,0,bytes,bytes.len())]"),
        ("req:[Disjoint(self,1,bytes,bytes.len())]","req:[Disjoint(self,1,bytes,1)]"),
        ("req:[Disjoint(self,1,bytes,bytes.len())]",""),
    ] {
        f.source("main.hue",&source.replace(old,new));
        f.request("verify",&[],false);
    }
    f.source("main.hue","struct Holder{data:[u8;2],offset:usize} fn write(x:&mut Holder,b:&mut [u8]) req:[Disjoint(x,1,b,b.len())]{x.offset=1;if b.len()>0{b[0]=2;}} fn main(){let mut a=Holder{data:[0,0],offset:0};write(&mut a,&mut a.data);}");
    f.request("verify",&[],false);
    f.source("main.hue","struct Cursor{offset:usize} fn forbidden(a:&mut Cursor,b:&[u8])->&[u8] req:[Disjoint(a,1,b,b.len())]{a.offset=1;b} fn main(){}");
    f.request("verify",&[],false);
}

#[test]
fn bounded_capacity_records_select_typed_key_witness_and_keep_dimensions_distinct() {
    let f=Fixture::new();
    let source=include_str!("../examples/bounded_capacity/main.hue");
    let opts=["--audit","--deny-trust","--deny-unchecked","--shared-cache","cache"];
    f.source("main.hue",source);
    assert_eq!(f.request("verify",&opts,true)["status"],"VERIFIED");
    assert_eq!(f.request("verify",&opts,true)["status"],"VERIFIED");
    let missing=source.replace("impl MapKey for Key", "impl OtherKey for Key");
    f.source("main.hue",&missing);
    f.request("verify",&opts,false);
    f.source("main.hue",&source.replace("Entry::<Key,Payload;3>::filled", "Entry::<Key,Payload;0>::filled"));
    f.request("verify",&opts,false);
    f.source("main.hue",source);
    assert_eq!(f.request("verify",&opts,true)["status"],"VERIFIED");
}
