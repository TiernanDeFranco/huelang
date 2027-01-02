use hue::{Session, Settings};
use std::{fs, sync::atomic::{AtomicUsize, Ordering}};
static NEXT: AtomicUsize = AtomicUsize::new(0);
fn check(source: &str) -> hue::Check {
    let directory = std::env::temp_dir().join(format!("hue-lend-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();
    let path=directory.join("main.hue");
    fs::write(&path, source).unwrap();
    let result = Session::one_shot().check(&path, Settings::default());
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&directory);
    result
}
const FULL: &str = include_str!("../examples/lent_callbacks/main.hue");

#[test]
fn synchronous_lending_proves_callback_without_proving_foreign_implementation() {
    let source = FULL.replace("use C \"lender.c\";", "");
    let result = check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let update = result.functions.iter().find(|f| f.signature.name == "update" || f.signature.name.ends_with("::update")).expect("verified callback");
    assert_eq!(result.summaries[update.id].status, hue::VerificationStatus::Verified);
    assert!(!result.summaries[update.id].assumes_foreign_contracts);
    let main = result.functions.iter().find(|f| f.signature.name == "main" || f.signature.name.ends_with("::main")).expect("caller");
    assert!(result.summaries[main.id].assumes_foreign_contracts);
}

#[test]
fn synchronous_lending_rejects_unproved_or_unmodeled_access() {
    let source = FULL.replace("use C \"lender.c\";", "");
    for modified in [
        source.replace("Lend(cb, env)", "Call(cb)"),
        source.replace("Read(env), Write(env), Lend", "Read(env), Lend"),
        source.replace("Lend(cb, env)", "Lend(env, cb)"),
        source.replace("req: [Disjoint(state, 1, env, 1)]", "req: [Disjoint(state, 1, env, 1), (*env).amount == 2]"),
        source.replace("req: [Disjoint(state, 1, env, 1)]", ""),
        source.replace("(*env).observed = (*state).hits;", "let one = [0]; (*env).observed = one[1];"),
        source.replace("struct Environment { amount: i32, observed: i32 }", "struct Environment { amount: i32, observed: i32, address: ^mut i32 }"),
    ] {
        let result = check(&modified);
        assert!(!result.diagnostics.is_empty(), "{modified}");
    }
}

#[test]
fn disjoint_closed_object_parameters_require_distinct_full_objects() {
    let source = r#"
#[abi(C)]
struct State { hits: i32 }
fn update(a: &mut State, b: &mut State) req: [Disjoint(a, 1, b, 1)] {
    (*a).hits=42;
    (*b).hits=7;
}
fn main() {
    let mut a=State { hits:0 };
    let mut b=State { hits:0 };
    update(&mut a, &mut b);
}
"#;
    let good = check(source);
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    let alias = check(&source.replace("update(&mut a, &mut b)", "update(&mut a, &mut a)"));
    assert!(!alias.diagnostics.is_empty(), "aliased writable arguments accepted");
    let tiny = check(&source.replace("Disjoint(a, 1, b, 1)", "Disjoint(a, 0, b, 1)"));
    assert!(!tiny.diagnostics.is_empty(), "zero extent established false isolation");
}

const THUNK_BODY: &str = r#"(state, env) => {
    let amount = (*env).amount;
    if (*state).hits == 40 && amount == 2 { (*state).hits = 42; };
    (*env).observed = (*state).hits;
    (*state).hits
}"#;

#[test]
fn native_lending_generates_independently_verified_arrow_thunk() {
    let source=FULL.replace("use C \"lender.c\";", "")
        .replace("lend(update, &mut env)", &format!("lend({THUNK_BODY}, &mut env)"));
    let result=check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let thunk=result.functions.iter().find(|f| f.signature.name.contains("<lend-arrow:")).expect("generated thunk");
    assert_eq!(result.summaries[thunk.id].status, hue::VerificationStatus::Verified);
    assert!(!result.summaries[thunk.id].assumes_foreign_contracts);
}

#[test]
fn native_arrow_rejects_unpacked_lexical_capture() {
    let source=FULL.replace("use C \"lender.c\";", "")
        .replace("let result = lend(update, &mut env);",
            &format!("let amount = 2; let result = lend({}, &mut env);", THUNK_BODY.replace("let amount = (*env).amount;", "")));
    let result=check(&source);
    assert!(result.diagnostics.iter().any(|d| d.message.contains("captures an enclosing local")), "{:#?}", result.diagnostics);
}

#[test]
fn native_lend_macro_creates_a_private_hygienic_environment() {
    let source=FULL.replace("use C \"lender.c\";", "")
        .replace("fn main() -> i32 {", r#"
fn make_environment(amount:i32)->Environment { Environment { amount:amount, observed:0 } }
macro visit {
    ($amount:expr,$callback:expr) => {{
        let mut temporary=make_environment($amount);
        lend($callback,&mut temporary)
    }}
}
fn main() -> i32 {"#)
        .replace("let mut env = Environment { amount: 2, observed: 0 };", "let temporary = 2;")
        .replace("lend(update, &mut env)", &format!("#visit[temporary, {THUNK_BODY}]"))
        .replace("result == 42 && env.observed == 42", "result == 42 && temporary == 2");
    let result=check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(result.functions.iter().any(|f| f.signature.name.contains("<lend-arrow:")));
}

#[test]
fn native_scoped_loan_lexical_capture() {
    let source = include_str!("../examples/scoped_native_loan/main.hue").replace("\r\n", "\n").replace("use C \"lender.c\";", "");
    let result = check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn native_scoped_loan_refusals() {
    let source = include_str!("../examples/scoped_native_loan/main.hue").replace("\r\n", "\n").replace("use C \"lender.c\";", "");
    for invalid in [
        source.replace("close_state(loan);", ""),
        source.replace("close_state(loan);", "close_state(loan); close_state(loan);"),
        source.replace("let result = ($callback)(loan.as_mut());", "let result = ($callback)(loan.as_mut()); let other = open_state(1);"),
        source.replace("if !loan.is_null()", "if true"),
        source.replace("let result = ($callback)(loan.as_mut());\n            close_state(loan);", "let s = loan.as_mut(); close_state(loan); let result = (*s).hits;"),
        source.replace("Loan(close_state)", ""),
        source.replace("EndLoan(state)", "Read(state)"),
    ] {
        assert_ne!(invalid, source, "negative fixture mutation must change the source");
        let result = check(&invalid);
        assert!(!result.diagnostics.is_empty(), "Invalid accepted: {invalid}");
    }
}


#[test]
fn native_scoped_loan_rejects_escape_and_unmodeled_calls() {
    let prefix = r#"
#[abi(C)]
struct State { hits: i32 }
trusted ffi fn open_state(enabled:i32) -> ^mut State effects: [Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects: [EndLoan(state)];
trusted ffi fn other_close(state:^mut State) effects: [EndLoan(state)];
trusted ffi fn read_state()->i32 effects: [];
fn helper()->i32 { read_state() }
"#;
    for body in [
        "if !loan.is_null() { let borrowed = loan.as_mut(); close_state(loan); let x = (*borrowed).hits; };",
        "if !loan.is_null() { let borrowed = loan.as_mut(); let array = [borrowed]; close_state(loan); };",
        "if !loan.is_null() { let borrowed = loan.as_mut(); let raw = ^mut *borrowed; let list = [raw]; close_state(loan); };",
        "if !loan.is_null() { let x = helper(); close_state(loan); };",
        "if !loan.is_null() { let x = read_state(); close_state(loan); };",
        "if !loan.is_null() { other_close(loan); };",
        "if !loan.is_null() { let visitor = (s) => { return; }; close_state(loan); };",
    ] {
        let result = check(&format!("{prefix} fn main() {{ let loan = open_state(1); {body} }}"));
        assert!(!result.diagnostics.is_empty(), "Invalid accepted: {body}");
    }
}


#[test]
fn native_scoped_loan_accepts_only_independent_local_helpers() {
    let prefix = r#"
#[abi(C)]
struct State { hits:i32 }
trusted ffi fn open_state(enabled:i32) -> ^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
trusted ffi fn read_state()->i32 effects:[];
fn total(s:&State)->i32 { (*s).hits }
fn update(s:&mut State, amount:i32)->i32 {
    if (*s).hits == 40 && amount == 2 { (*s).hits=42; };
    (*s).hits
}
fn helper()->i32 { 2 }
fn main()->i32 {
    let loan = open_state(1);
    if !loan.is_null() {
        let s = loan.as_mut();
        let value = update(s, helper());
        let read = total(&*s);
        close_state(loan);
        if value == read { 0 } else { 1 }
    } else { 1 }
}
"#;
    let checked=check(prefix);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let directory = std::env::temp_dir().join(format!("hue-loan-edit-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();
    let path=directory.join("main.hue");
    fs::write(&path,prefix).unwrap();
    let mut session=Session::default();
    assert!(session.check(&path,Settings::default()).diagnostics.is_empty());
    let changed=prefix.replace("fn helper()->i32 { 2 }", "fn helper()->i32 { read_state() }");
    fs::write(&path,&changed).unwrap();
    let warm=session.check(&path,Settings::default());
    let cold=Session::one_shot().check(&path,Settings::default());
    assert!(!warm.diagnostics.is_empty());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    let _=fs::remove_file(&path); let _=fs::remove_dir(&directory);
    for bad in [
        prefix.replace("fn helper()->i32 { 2 }", "fn helper()->i32 { read_state() }"),
        prefix.replace("let read = total(&*s);\n        close_state(loan);", "close_state(loan); let read = total(&*s);"),
        prefix.replace("fn total(s:&State)->i32 { (*s).hits }", "fn total(s:&State)->i32 { #[trust((*s).hits >= 0, reason=\"native side assumptions\")]; (*s).hits }"),
    ] {
        assert_ne!(bad, prefix);
        let result=check(&bad);
        assert!(!result.diagnostics.is_empty(), "Accepted non-independent helper: {bad}");
    }
}


// Exact source shapes from the installed pre-change native-loan audit.
// Nominal by-value records are not borrowed C objects. Only the independently
// proved direct monomorphic body may use the additional closed value shape.
#[test]
fn native_scoped_loan_closed_nominal_values() {
    let cases = [
        ("01-exact-nominal-by-value", true, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(m.id());
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("02-prebind-positive", true, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let raw=m.id();let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(raw);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("03-direct-field-positive", true, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("04-nominal-arg-only", true, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn arg_only(value:NodeID)->u64{value.raw}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=arg_only(m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("05-nominal-return-only", true, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn make(value:u64)->NodeID{NodeID{raw:value}}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(make(42));
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("06-c-layout-control", true, r###"#[abi(C)]
struct NodeID{raw:u64}
#[abi(C)]
struct NodeRef{id:NodeID}
struct Marker{unused:u8}
impl NodeRef{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn main()->i32{
 let m:NodeRef=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(m.id());
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("07-c-abi-reference-positive", true, r###"#[abi(C)]
struct State{hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn update(value:&mut State,n:u64){value.hits=n;}
fn main()->i32{let loan=open_state(1);if loan.is_null(){return 1;}let state=loan.as_mut();update(state,42);close_state(loan);0}
"###),
        ("08-ordinary-reference-control", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn read(value:&NodeID)->u64{value.raw}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=read(&m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("09-pointer-bearing-value-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
struct PointerBox{p:^u64}
fn read_box(value:PointerBox)->u64{0}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let n:u64=42;let b=PointerBox{p:^n};let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=read_box(b);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("10-owned-value-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
struct OwnerBox{p:@u64}
fn read_box(value:&OwnerBox)->u64{*value.p}
@fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let initial:u64=42;let pending=try_alloc@(initial);if pending==None{return 2;}let b=OwnerBox{p:pending.inner()};let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=read_box(&b);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("11-foreign-helper-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
trusted ffi fn read_world()->u64 effects:[];
fn helper(value:NodeID)->u64{read_world()}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=helper(m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("12-local-trust-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn helper(value:NodeID)->u64{let raw=value.raw;#[trust(raw<100,reason="fixture")];raw}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=helper(m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("13-local-alloc-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
@fn helper(value:NodeID)->u64{let p=try_alloc@(value.raw);if p==None{return 0;}let n=p.inner();let result=*n;~n;result}
@fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=helper@(m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("14-stale-loan-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 let value=m.id;close_state(loan);state.raw=Option::Some(value);
 state.hits=42;
 0
}
"###),
        ("15-mutating-ordinary-reference-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn mutate(value:&mut NodeID){value.raw=7;}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 let mut val=m.id;mutate(&mut val);state.raw=Option::Some(val);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("16-warm-edit", true, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn helper(value:NodeID)->NodeID{value}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(helper(m.id));
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("17-unresolved-generic-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn copy<T:Copy>(value:T)->T{value}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(copy(m.id));
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("18-function-callback-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn callback(value:NodeID)->u64{value.raw}
fn invoke(cb:fn(NodeID)->u64,arg:NodeID)->u64{cb(arg)}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=invoke(callback,m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("19-embedded-reference-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
struct RefBox{p:&u64}
fn read_box(value:RefBox)->u64{*value.p}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let n:u64=42;let b=RefBox{p:&n};let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=read_box(b);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("20-foreign-callback-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
trusted ffi fn invoke(cb:fn(u64)->u64,value:u64)->u64 effects:[Call(cb)];
fn callback(value:u64)->u64{value}
fn helper(value:NodeID)->u64{invoke(callback,value.raw)}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.hits=helper(m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("21-indirect-nominal-negative", false, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn identity(value:NodeID)->NodeID{value}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let cb:fn(NodeID)->NodeID=identity;let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(cb(m.id));
 state.hits=42;
 close_state(loan);
 0
}
"###),
        ("22-copy-plus-borrowed-reference", true, r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
#[abi(C)]
struct State{hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn update(state:&mut State,id:NodeID){state.hits=id.raw;}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 update(state,m.id);
 state.hits=42;
 close_state(loan);
 0
}
"###),
    ];
    for (name, accepted, source) in cases {
        let result = check(source);
        if accepted {
            assert!(result.diagnostics.is_empty(), "{name}: {:#?}", result.diagnostics);
        } else if name.starts_with("14-") {
            assert!(result.diagnostics.iter().any(|d| d.code == "HUE-M003"), "{name}: {:#?}", result.diagnostics);
        } else {
            assert!(result.diagnostics.iter().any(|d| d.code == "HUE-M090"
                && d.reason.iter().any(|r| r.contains("scoped native loan may call only independently verified"))),
                "{name}: {:#?}", result.diagnostics);
        }
    }
}

#[test]
fn native_scoped_loan_nominal_summary_edit_is_not_stale() {
    let source = r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn helper(value:NodeID)->NodeID{value}
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(helper(m.id));
 state.hits=42;
 close_state(loan);
 0
}
"###;
    let directory = std::env::temp_dir().join(format!("hue-nominal-loan-edit-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("main.hue");
    fs::write(&path, source).unwrap();
    let mut session = Session::default();
    assert!(session.check(&path, Settings::default()).diagnostics.is_empty());
    let changed = source.replace("fn helper(value:NodeID)->NodeID{value}",
        "trusted ffi fn native_id()->u64 effects:[]; fn helper(value:NodeID)->NodeID{NodeID{raw:native_id()}}");
    assert_ne!(changed, source);
    fs::write(&path, &changed).unwrap();
    let warm = session.check(&path, Settings::default());
    let cold = Session::one_shot().check(&path, Settings::default());
    assert_eq!(warm.diagnostics, cold.diagnostics);
    assert!(warm.diagnostics.iter().any(|d| d.code == "HUE-M090"
        && d.reason.iter().any(|r| r.contains("scoped native loan may call only independently verified"))),
        "{:#?}", warm.diagnostics);
    fs::write(&path, source).unwrap();
    assert!(session.check(&path, Settings::default()).diagnostics.is_empty());
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&directory);
}

// A generic phantom marker is nominal, not a runtime TypeParam. Type-driven
// staged bodies have separate concrete identities; their actual proof must
// decide eligibility, including after a warm substitution edit.
#[test]
fn native_scoped_loan_phantom_instantiation_controls() {
    let source = r###"struct NodeID{raw:u64}
struct NodeRef<T>{id:NodeID}
struct Marker{unused:u8}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
struct State{raw:Option<NodeID>,hits:u64}
trusted ffi fn open_state(enabled:i32)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
fn main()->i32{
 let m:NodeRef<Marker>=NodeRef{id:NodeID{raw:42}};
 let loan=open_state(1);
 if loan.is_null(){return 1;}
 let state=loan.as_mut();
 state.raw=Option::Some(m.id());
 state.hits=42;
 close_state(loan);
 0
}
"###;
    let marker = source.replace("struct Marker{unused:u8}", "struct Marker{unused:u64}");
    for good in [marker.as_str(), source] {
        let result = check(good);
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    }
    let bad_cases = [
        source.replace("struct Marker{unused:u8}", "struct Marker{unused:^u64}"),
        source.replace("struct Marker{unused:u8}", "struct Marker{unused:@u64}"),
        source.replace("impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}",
            "trusted ffi fn native_id()->u64 effects:[]; impl<T> NodeRef<T>{fn id(self)->NodeID{NodeID{raw:native_id()}}}"),
        source.replace("impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}",
            "static mut seen:bool=false; impl<T> NodeRef<T>{fn id(self)->NodeID{seen=true;self.id}}"),
    ];
    for (i,bad) in bad_cases.iter().enumerate() {
        assert_ne!(*bad, source);
        let result = check(bad);
        // Pointer/owner markers may be rejected by generic type checking,
        // before any callee proof. Otherwise demand the actual loan gate.
        assert!(result.diagnostics.iter().any(|d|
            (i < 2 && matches!(d.code.as_str(), "HUE-T015" | "HUE-T004")) ||
            (d.code == "HUE-M090" && d.reason.iter().any(|r| r.contains("scoped native loan may call only independently verified")))),
            "bad phantom {i}: {:#?}", result.diagnostics);
    }

    let staged = source.replace("impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}",
        "trusted ffi fn native_id()->u64 effects:[]; impl<T> NodeRef<T>{fn id(self)->NodeID{#if size_of::<T>() == 1 {self.id} #else {NodeID{raw:native_id()}}}}");
    assert_ne!(staged,source);
    let directory = std::env::temp_dir().join(format!("hue-phantom-loan-edit-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("main.hue");
    fs::write(&path,&staged).unwrap();
    let mut session=Session::default();
    let good=session.check(&path,Settings::default());
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    let changed=staged.replace("struct Marker{unused:u8}","struct Marker{unused:u64}");
    assert_ne!(staged,changed);
    fs::write(&path,&changed).unwrap();
    let warm=session.check(&path,Settings::default());
    let cold=Session::one_shot().check(&path,Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(warm.diagnostics.iter().any(|d| d.code=="HUE-M090" &&
        d.reason.iter().any(|r|r.contains("scoped native loan may call only independently verified"))),
        "{:#?}",warm.diagnostics);
    fs::write(&path,&staged).unwrap();
    assert!(session.check(&path,Settings::default()).diagnostics.is_empty());
    let _=fs::remove_file(&path);let _=fs::remove_dir(&directory);
}
