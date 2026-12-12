use hue::{Session, Settings, ir::InstrKind, native};
use std::{env, fs, path::PathBuf};

fn main() {
    let mut args = env::args_os().skip(1);
    let source = PathBuf::from(args.next().expect("Hue source path"));
    let destination = PathBuf::from(args.next().expect("output directory"));
    let checked = Session::default().check(&source, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let kernel = checked
        .functions
        .iter()
        .find(|function| function.signature.name == "kernel")
        .expect("benchmark kernel");
    let emitted = native::emit_with_limit(&checked, 1).expect("verify and emit native C");
    let proof_assertions = kernel
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction.kind, InstrKind::AssertProof(_)))
        .count();
    fs::write(destination.join("program.h"), emitted.header).expect("write C declarations");
    fs::write(
        destination.join("program.c"),
        format!("#include \"program.h\"\n{}", emitted.units[0]),
    )
    .expect("write generated C");
    println!("hue_f{} {proof_assertions}", kernel.id);
}
