use hue::{Check, Session, Settings, VerificationStatus, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/typed_staging/main.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/typed_staging/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

#[test]
fn only_concrete_staged_bodies_are_verified_and_runtime_branches_stay_runtime() {
    let result = check(&mut Session::one_shot(), SOURCE);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    for template in ["choose", "type_code", "fields_equal", "write_pair"] {
        let f = result
            .functions
            .iter()
            .find(|f| f.signature.name == template)
            .unwrap();
        assert_eq!(result.summaries[f.id].status, VerificationStatus::Declared);
    }
    let mut choose = result
        .functions
        .iter()
        .filter(|f| f.signature.name.starts_with("choose::<"));
    assert_eq!(choose.clone().count(), 3);
    assert!(choose.all(|f| {
        let branches = f
            .blocks
            .iter()
            .filter(|block| matches!(block.end, hue::ir::Terminator::Branch { .. }))
            .count();
        result.summaries[f.id].status == VerificationStatus::Verified
            && branches == usize::from(f.signature.name == "choose::<i32, bool>")
    }));
    let codes: Vec<_> = result
        .functions
        .iter()
        .filter(|f| f.signature.name.starts_with("type_code::<"))
        .collect();
    assert_eq!(codes.len(), 3);
    assert!(codes.iter().all(|f| {
        f.blocks
            .iter()
            .all(|block| !matches!(block.end, hue::ir::Terminator::Branch { .. }))
    }));
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&result, false, false).is_ok());
}

#[test]
fn errors_follow_the_selected_types_and_generated_writes_under_live_edits() {
    let source = SOURCE.replace("\r\n", "\n");
    let mut session = Session::default();
    assert!(check(&mut session, &source).diagnostics.is_empty());
    for (from, to, code) in [
        ("T == i32 && B == bool", "T == i32 && B == i32", "HUE-T004"),
        ("#match T", "#match value", "HUE-C002"),
        (
            "field_count::<T>() == 2",
            "field_count::<T>() == 3",
            "HUE-M009",
        ),
        ("slot += 1;", "slot += 2;", "HUE-M001"),
        ("fields_of[T]", "fields_of[i32]", "HUE-C002"),
        (
            "dst[slot] = field.get(value);",
            "dst[slot] = field;",
            "HUE-C002",
        ),
    ] {
        assert!(source.contains(from));
        let edited = source.replace(from, to);
        let cold = check(&mut Session::one_shot(), &edited);
        let warm = check(&mut session, &edited);
        assert_eq!(cold.diagnostics, warm.diagnostics);
        assert!(
            warm.diagnostics.iter().any(|d| d.code == code),
            "{to}: {:#?}",
            warm.diagnostics
        );
        assert!(native::emit(&warm).is_err());
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        assert!(native::emit_cranelift(&warm, false, false).is_err());
    }
    let reordered = source
        .replace("    if choose(other, true) != 17 { return 3; }\n", "")
        .replace(
            "    if choose(number, true)",
            "    if choose(other, true) != 17 { return 3; }\n    if choose(number, true)",
        );
    assert_ne!(source, reordered);
    let warm = check(&mut session, &reordered);
    let cold = check(&mut Session::one_shot(), &reordered);
    assert!(warm.diagnostics.is_empty(), "{:#?}", warm.diagnostics);
    assert_eq!(
        native::emit(&warm).unwrap().units,
        native::emit(&cold).unwrap().units
    );
    assert!(check(&mut session, &source).diagnostics.is_empty());
}

#[test]
fn staged_typed_match_preserves_older_compile_time_value_patterns() {
    let source = r#"
        fn flag() -> bool { true }
        fn legacy_bool() -> i32 { #match true { true => 4, false => 9 } }
        fn legacy_call() -> i32 { #match flag() { true => 4, _ => 9 } }
        fn legacy_option() -> i32 { #match Option::Some(4) { Some(n) => n, None => 9 } }
        fn main() -> i32 { legacy_bool() + legacy_call() + legacy_option() }
    "#;
    let result = check(&mut Session::one_shot(), source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(native::emit(&result).is_ok());
    // Unit-only enums now support typed CTFE; owning sums remain excluded.
    let supported = r#"
        enum State { Ready, Waiting }
        fn main() -> i32 { #match State::Ready { State::Ready => 4, _ => 9 } }
    "#;
    let result=check(&mut Session::one_shot(),supported);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(native::emit(&result).is_ok());
    let unsupported = "enum State { Ready, Waiting(@i32) } fn main(){ #(State::Ready); }";
    let result = check(&mut Session::one_shot(), unsupported);
    assert!(result.diagnostics.iter().any(|d|d.code=="HUE-C001"),"{:#?}",result.diagnostics);
}

#[test]
fn reflected_field_metadata_specializes_without_runtime_dispatch() {
    let source = r#"
        struct Point { x: i32, y: i32 }
        fn write_pair<T: Copy>(value: T, dst: &mut [i32])
            req: [dst.len() == 2]
        {
            #for field in fields_of[T] {
                #if field.is_copy() && !field.needs_drop() {
                    dst[field.index()] = field.get(value);
                }
            }
        }
        fn main() -> i32 {
            let p = Point { x: 13, y: 29 };
            let mut dst = [0, 0];
            write_pair(p, &mut dst);
            if dst[0] != 13 || dst[1] != 29 { return 1; }
            0
        }
    "#;
    let mut session = Session::default();
    let result = check(&mut session, source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&result, false, false).is_ok());
    for (from, to) in [
        ("field.index()", "field.index() + 2"),
        ("field.index()", "field.index(1)"),
        ("field.is_copy()", "field.is_copy@( )"),
    ] {
        let edited = source.replace(from, to);
        let cold = check(&mut Session::one_shot(), &edited);
        let warm = check(&mut session, &edited);
        assert!(!cold.diagnostics.is_empty(), "{to}");
        assert_eq!(cold.diagnostics, warm.diagnostics);
    }
}

#[test]
fn reflected_types_select_only_valid_specialized_field_operations() {
    let source=r#"
        type Score = i32;
        struct Mixed { total:Score, ready:bool, other:u32 }
        struct A { x:i32 }
        struct B { x:i32 }
        struct Pair { a:A, b:B }
        fn count_type<T:Copy,U:Copy>(value:T,sample:U)->usize {
            let mut n:usize=0;
            #for field in fields_of[T] {
                #if field.type_of()==U { n+=1; }
            }
            n
        }
        fn encode<T:Copy>(value:T,dst:&mut [i32])
            req:[dst.len()==3]
        {
            #for field in fields_of[T] {
                #if field.type_of() == i32 {
                    dst[field.index()]=field.get(value);
                } #else {
                    #if bool == field.type_of() {
                        let flag=if field.get(value) {1} else {0};
                        dst[field.index()]=flag;
                    } #else {
                        dst[field.index()]=17;
                    }
                }
            }
        }
        fn count_i32()->usize {
            let mut n:usize=0;
            #for field in fields_of[Mixed] {
                #if field.type_of()==Score { n+=1; }
            }
            n
        }
        fn main()->i32 {
            let mut dst=[0,0,0];
            encode(Mixed{total:42,ready:true,other:7},&mut dst);
            if dst[0]!=42 || dst[1]!=1 || dst[2]!=17 || count_i32()!=1{return 1;}
            let p=Pair{a:A{x:1},b:B{x:2}};
            if count_type(p,A{x:0})!=1 || count_type(p,0)!=0{return 2;}
            0
        }
    "#;
    let mut session=Session::default();
    let baseline=check(&mut session,source);
    assert!(baseline.diagnostics.is_empty(),"{:#?}",baseline.diagnostics);
    assert!(native::emit(&baseline).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&baseline,false,false).is_ok());
    let changed=source.replace("other:u32","other:i32");
    let warm=check(&mut session,&changed);
    let cold=check(&mut Session::one_shot(),&changed);
    assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);
    assert_eq!(native::emit(&warm).unwrap().units,native::emit(&cold).unwrap().units);
    assert_ne!(native::emit(&warm).unwrap().units,native::emit(&baseline).unwrap().units);
    for wrong in [
        source.replace("field.type_of() == i32","field.type_of() == MissingType"),
        source.replace("field.type_of() == i32","field.type_of@( ) == i32"),
        source.replace("dst[field.index()]=field.get(value);","let illegal=field.type_of();"),
        source.replace("#if field.type_of() == i32","if field.type_of() == i32"),
    ]{
        let warm=check(&mut session,&wrong);
        let cold=check(&mut Session::one_shot(),&wrong);
        assert!(!cold.diagnostics.is_empty(),"{wrong}");
        assert_eq!(warm.diagnostics,cold.diagnostics);
    }
}

#[test]
fn user_defined_derive_dispatches_to_typed_macro_and_rechecks_generated_impl() {
    let source = r#"
use std::syntax::{StructSyntax,DeclListSyntax};
trait FieldCount {fn count(self)->usize;}
macro fn derive_FieldCount(item:StructSyntax)->DeclListSyntax {
    let owner=item.name();
    quote {impl FieldCount for $(owner) {
        fn count(self)->usize {let mut result:usize=0; #for field in fields_of[$(owner)] {result+=1;} result}
    }}
}
#[derive(FieldCount)]
struct Pair {a:i32,b:bool}
fn count<T:FieldCount>(value:T)->usize{value.count()}
fn main()->i32{if count(Pair{a:4,b:true})==2{0}else{1}}
"#;
    let mut session=Session::default();
    let result=check(&mut session,source);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&result,false,false).is_ok());
    let invalid=source.replace("#[derive(FieldCount)]","#[derive(UnknownCodec)]");
    let result=check(&mut session,&invalid);
    assert!(result.diagnostics.iter().any(|d|d.code=="HUE-X011"));
    assert!(check(&mut session,source).diagnostics.is_empty());
}

#[test]
fn reflection_intrinsic_accepts_explicit_staged_prefix() {
    let alternate=SOURCE.replace("in fields_of[","in #fields_of[");
    let mut session=Session::default();
    let verified=check(&mut session,&alternate);
    assert!(verified.diagnostics.is_empty(),"{:#?}",verified.diagnostics);
    assert!(native::emit(&verified).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&verified,false,false).is_ok());
    assert!(check(&mut session,SOURCE).diagnostics.is_empty());
}

#[test]
fn reflected_field_types_are_concrete_local_type_arguments_and_recheck_on_edit() {
    let source=include_str!("../examples/reflected_field_types/main.hue");
    let mut session=Session::default();
    let baseline=check(&mut session,source);
    assert!(baseline.diagnostics.is_empty(),"{:#?}",baseline.diagnostics);
    let prior=native::emit(&baseline).unwrap().units;
    let changed=source.replace("enabled:bool","enabled:u64");
    let warm=check(&mut session,&changed);
    let cold=check(&mut Session::one_shot(),&changed);
    assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);
    assert_eq!(native::emit(&warm).unwrap().units,native::emit(&cold).unwrap().units);
    assert_ne!(native::emit(&warm).unwrap().units,prior);
    let invalid=source.replace("fn main()->i32{","fn main()->i32{let invalid:Marker<field::Type>=Marker{unused:0};");
    let rejected=check(&mut session,&invalid);
    assert!(!rejected.diagnostics.is_empty());
    assert!(native::emit(&rejected).is_err());
}

#[test]
fn field_fragment_derive_constructs_heterogeneous_owned_records() {
    let source=include_str!("../examples/derived_owned_fields/main.hue");
    let result=check(&mut Session::one_shot(),source);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&result,false,false).is_ok());
    let invalid=source.replace("$(item.field_type(i))","$(item.field_type(99))");
    let rejected=check(&mut Session::one_shot(),&invalid);
    assert!(!rejected.diagnostics.is_empty());
}
#[test]
fn imported_macro_typed_lets_and_language_builtins_are_hygienic() {
    let entry=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/typed_macro_lets/main.hue");
    let result=Session::default().check(&entry,Settings::default());
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    native::emit(&result).unwrap();
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    native::emit_cranelift(&result,false,false).unwrap();
}
