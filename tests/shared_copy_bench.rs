//! Run with cargo test --test shared_copy_bench -- --ignored --nocapture.
//! Copy this file and the example to the baseline checkout for a matched run.
use hue::{Session, Settings, native};
use std::{path::Path, time::Instant};

const SOURCE: &str = include_str!("../examples/shared_copy_prefix/main.hue");

#[test]
#[ignore = "manual timing and native object export"]
fn edited_copy_prefix_codegen() {
    let example =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/shared_copy_prefix/main.hue");
    let scaled = std::env::var_os("HUE_PREFIX_SCALE").is_some();
    let source = if scaled {
        let mut declarations = String::new();
        let mut checks = String::new();
        for index in 0..24 {
            use std::fmt::Write;
            writeln!(declarations, "struct Row{index} {{ key: u32, value: u32 }}").unwrap();
            writeln!(checks, "    let r{index} = [Row{index} {{ key: 2, value: 3 }}, Row{index} {{ key: 5, value: 7 }}];").unwrap();
            writeln!(
                checks,
                "    let row{index} = copied_second(&r{index});\n    if row{index}.value != 7 {{ return 6; }}"
            )
            .unwrap();
        }
        SOURCE.replace(
            "fn main() -> i32 {",
            &format!("{declarations}fn main() -> i32 {{\n{checks}"),
        )
    } else {
        SOURCE.to_owned()
    };
    // Alternate an actual value in one caller, retaining the compiler session.
    let sources = [source.clone(), source.replace("[7, 250]", "[8, 250]")];
    assert_ne!(sources[0], sources[1]);
    let mut session = Session::default();
    let mut samples = Vec::new();
    let mut native_samples = Vec::new();
    let mut object = None;
    for i in 0..68 {
        let start = Instant::now();
        let checked = session.check_edited_entry(
            &example,
            Settings::default(),
            &Default::default(),
            sources[i % 2].clone(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let native_start = Instant::now();
        let output = native::emit_cranelift(&checked, false, false).unwrap();
        if i >= 8 {
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            native_samples.push(native_start.elapsed().as_secs_f64() * 1000.0);
        }
        object = Some(output.code.bytes);
    }
    fn median(mut values: Vec<f64>) -> f64 {
        values.sort_by(f64::total_cmp);
        (values[values.len() / 2 - 1] + values[values.len() / 2]) / 2.0
    }
    let checked =
        session.check_edited_entry(&example, Settings::default(), &Default::default(), source);
    let dev = object.unwrap();
    let dev_ir = native::emit_cranelift(&checked, false, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    if let Ok(expected) = std::env::var("HUE_PREFIX_EXPECT_SHARED") {
        assert_eq!(
            dev_ir
                .matches("; hue_copy_prefix_shared\n")
                .count()
                .to_string(),
            expected
        );
    }
    let release = native::emit_cranelift(&checked, true, false)
        .unwrap()
        .code
        .bytes;
    println!(
        "scaled={scaled} iterations=60 edit_to_object_median_ms={:.3} native_emit_median_ms={:.3} dev_object_bytes={} release_object_bytes={} specialized_bodies={} shared_bodies={}",
        median(samples),
        median(native_samples),
        dev.len(),
        release.len(),
        dev_ir.matches("; copy_prefix (").count(),
        dev_ir.matches("; hue_copy_prefix_shared\n").count(),
    );
    if let Some(directory) = std::env::var_os("HUE_PREFIX_OBJECTS") {
        let directory = Path::new(&directory);
        std::fs::create_dir_all(directory).unwrap();
        std::fs::write(directory.join("dev.obj"), dev).unwrap();
        std::fs::write(directory.join("release.obj"), release).unwrap();
    }
}
