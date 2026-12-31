use hue::{
    Check, Session, Settings,
    syntax::{ExprKind, StmtKind},
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const SHADER: &str = r#"use "./math.huesl"::{shade as tint};
const COLOR: f32 = tint(0.75);

@draw var<storage, read> vertices: array<vec4<f32>>;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vertices[index];
}

@fragment
fn fragment() -> @location(0) vec4<f32> {
    return vec4<f32>(COLOR, 0.0, 0.0, 1.0);
}
"#;

const MATH: &str = r#"use "./values.huesl"::{FACTOR};
pub const fn shade(value: f32) -> f32 {
    return value * FACTOR;
}
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn quad() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "hue-huesl-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.write(
            "main.hue",
            r#"use pkg::api;
fn main() -> i32 {
    let vb = api::vertex_bindless();
    let fb = api::fragment_bindless();
    let vf = api::vertex_fallback();
    let ff = api::fragment_fallback();
    let reflection = api::bindings();
    if vb[0] == 119734787 && fb[0] == 119734787 &&
       vf[0] == 119734787 && ff[0] == 119734787 &&
       api::draw_size() == 4 && reflection[0].push_offset == 0 { 0 } else { 1 }
}
"#,
        );
        fixture.write(
            "api.hue",
            "pub use pkg::shaders::quad::{vertex_bindless, fragment_bindless, vertex_fallback, fragment_fallback, draw_size, bindings};",
        );
        fixture.write("shaders/quad.huesl", SHADER);
        fixture.write("shaders/math.huesl", MATH);
        fixture.write("shaders/values.huesl", "pub const FACTOR: f32 = 0.5;\n");
        fixture
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn check(&self, session: &mut Session) -> Check {
        session.check(&self.0.join("main.hue"), Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn shader_words(check: &Check, export: &str) -> Vec<u32> {
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let body = &check
        .project
        .functions
        .iter()
        .find(|entry| entry.function.name == export)
        .unwrap_or_else(|| panic!("missing shader export {export}"))
        .function
        .body;
    let array = body.tail.as_deref().or_else(|| {
        body.stmts.last().and_then(|stmt| match &stmt.kind {
            StmtKind::Return(Some(value)) => Some(value),
            _ => None,
        })
    });
    let Some(ExprKind::Array(words)) = array.map(|value| &value.kind) else {
        panic!("{export} must return an array of words");
    };
    words
        .iter()
        .map(|word| match word.kind {
            ExprKind::Int(value) => u32::try_from(value).unwrap(),
            _ => panic!("expected literal SPIR-V word, got {:?}", word.kind),
        })
        .collect()
}

fn instructions(words: &[u32]) -> impl Iterator<Item = &[u32]> {
    assert_eq!(words[0], 0x0723_0203);
    let mut remaining = &words[5..];
    std::iter::from_fn(move || {
        let count = (remaining.first()? >> 16) as usize;
        assert!(count != 0 && count <= remaining.len(), "malformed SPIR-V");
        let (instruction, rest) = remaining.split_at(count);
        remaining = rest;
        Some(instruction)
    })
}

fn has_entry(words: &[u32], model: u32) -> bool {
    // OpEntryPoint uses execution models 0 (Vertex) and 4 (Fragment).
    instructions(words)
        .any(|op| op[0] & 0xffff == 15 && op[1] == model && op.get(3..5) == Some(&[0x6e69_616d, 0]))
}

fn has_float_constant(words: &[u32], value: f32) -> bool {
    // Match OpTypeFloat for 32-bit floats, then find the literal on OpConstant.
    let floats: Vec<_> = instructions(words)
        .filter(|op| op[0] & 0xffff == 22 && op[2] == 32)
        .map(|op| op[1])
        .collect();
    instructions(words).any(|op| {
        op[0] & 0xffff == 43 && op.len() == 4 && floats.contains(&op[1]) && op[3] == value.to_bits()
    })
}

#[test]
#[cfg(windows)]
fn render_examples_lower_with_their_native_bridges() {
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    for demo in ["render_quad_hue", "render_scene", "render_stages"] {
        let root = examples.join(demo).join("src/main.hue");
        let check = Session::one_shot().check(&root, Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{demo}: {:#?}",
            check.diagnostics
        );
        let emitted = hue::native::emit(&check).unwrap();
        let includes = |file: &str| {
            emitted
                .c_sources
                .iter()
                .any(|source| source.0.ends_with(file))
        };
        assert!(includes("render/native/hue_bridge.c"));
        assert!(includes("render/native/hue_vulkan.c"));
        if demo == "render_stages" {
            assert!(includes("render/native/hue_compute.c"));
            assert!(includes("render/native/hue_targets.c"));
        }
        assert_eq!(includes("render/native/hue_draw.c"), demo == "render_scene");
    }
}

#[test]
#[ignore = "requires SPIRV-Tools spirv-val on PATH"]
fn validate_shipped_programs_for_vulkan_13() {
    for program in ["quad", "canvas", "map", "triangle", "post"] {
        let fixture = Fixture::quad();
        if matches!(program, "triangle" | "map" | "post") {
            fixture.write(
                "shaders/quad.huesl",
                match program {
                    "map" => include_str!("../examples/render_stages/src/map.huesl"),
                    "triangle" => include_str!("../examples/render_stages/src/triangle.huesl"),
                    _ => include_str!("../examples/render_stages/src/post.huesl"),
                },
            );
        } else if program == "quad" {
            fixture.write(
                "shaders/quad.huesl",
                include_str!("../examples/render_quad_hue/src/shaders/quad.huesl"),
            );
            fixture.write(
                "shaders/geometry.huesl",
                include_str!("../examples/render_quad_hue/src/shaders/geometry.huesl"),
            );
        } else {
            fixture.write(
                "shaders/quad.huesl",
                include_str!("../std/src/render/shaders/canvas.huesl"),
            );
        }
        fixture.write(
            "main.hue",
            if program == "map" {
                "use pkg::shaders::quad; fn main() -> u32 { quad::cpu(8, 2) }"
            } else {
                "use pkg::shaders::quad; fn main() -> u32 { quad::draw_size() }"
            },
        );
        let check = fixture.check(&mut Session::default());
        let mut stages = vec![
            "vertex_bindless",
            "fragment_bindless",
            "vertex_fallback",
            "fragment_fallback",
        ];
        if program == "map" {
            stages = vec!["compute_spirv"];
        } else if program == "triangle" {
            stages.extend(["mesh_bindless", "mesh_fallback"]);
        }
        for stage in stages {
            let bytes: Vec<_> = shader_words(&check, stage)
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            let path = fixture.0.join(format!("{program}-{stage}.spv"));
            fs::write(&path, bytes).unwrap();
            let result = std::process::Command::new("spirv-val")
                .args(["--target-env", "vulkan1.3"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{program} {stage}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
}

#[test]
fn hue_reexports_both_spirv_variants_and_draw_reflection() {
    let fixture = Fixture::quad();
    // A sibling source file is not compiled just because it exists.
    fixture.write("shaders/unused.huesl", "not a shader");
    let check = fixture.check(&mut Session::default());
    let vertex_bindless = shader_words(&check, "vertex_bindless");
    let vertex_fallback = shader_words(&check, "vertex_fallback");
    assert!(has_entry(&vertex_bindless, 0));
    assert!(has_entry(&vertex_fallback, 0));
    assert_ne!(vertex_bindless, vertex_fallback);
    for name in ["fragment_bindless", "fragment_fallback"] {
        let fragment = shader_words(&check, name);
        assert!(has_entry(&fragment, 4));
        assert!(has_float_constant(&fragment, 0.375));
    }
}

#[test]
fn reload_uses_draw_and_storage_layout_but_ignores_shading_edits() {
    let fixture = Fixture::quad();
    let path = fixture.0.join("shaders/quad.huesl");
    let export = || hue::shader_artifact(&path, &fixture.0).unwrap();
    let (first, bytes) = export();
    assert_eq!(&bytes[..4], b"HSP1");
    assert_eq!(first["draw_bytes"], 4);
    assert_eq!(first["stages"].as_array().unwrap().len(), 4);
    fixture.write(
        "shaders/quad.huesl",
        &SHADER.replace("tint(0.75)", "tint(0.25)"),
    );
    let (edit, newer) = export();
    assert_ne!(bytes, newer);
    assert_eq!(first["layout_id"], edit["layout_id"]);
    let different = SHADER
        .replace("array<vec4<f32>>", "array<vec3<f32>>")
        .replace(
            "return vertices[index];",
            "return vec4f(vertices[index], 1.0);",
        );
    fixture.write("shaders/quad.huesl", &different);
    assert_ne!(first["layout_id"], export().0["layout_id"]);
    fixture.write(
        "shaders/quad.huesl",
        &format!("{SHADER}\n@draw var mvp: mat4x4f;"),
    );
    let extended = export().0;
    assert_eq!(extended["draw_bytes"], 80);
    assert_ne!(first["layout_id"], extended["layout_id"]);
}

#[test]
fn shader_exports_typed_draw_payload_and_packs_declared_order() {
    let fixture = Fixture::quad();
    fixture.write(
        "main.hue",
        r#"use pkg::shaders::quad;
fn main() -> i32 {
    let draw = quad::Draw { vertices: quad::buffer(7) };
    let packed = quad::pack(draw);
    if packed[0] == 7 && quad::draw_size() == 4 { 0 } else { 1 }
}
"#,
    );
    let check = fixture.check(&mut Session::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
fn shader_draw_payload_rejects_a_texture_handle_for_a_buffer_field() {
    let fixture = Fixture::quad();
    fixture.write(
        "shaders/quad.huesl",
        &format!("{}\n@draw var image: texture_2d<f32>;\n", SHADER),
    );
    fixture.write(
        "main.hue",
        r#"use pkg::shaders::quad;
fn main() -> i32 {
    let draw = quad::Draw { vertices: quad::texture(7) };
    let packed = quad::pack(draw);
    if packed[0] == 7 { 0 } else { 1 }
}
"#,
    );
    let check = fixture.check(&mut Session::default());
    assert!(
        check.diagnostics.iter().any(|diagnostic| {
            diagnostic.code.starts_with("HUE-") && diagnostic.message.contains("BufferHandle")
        }),
        "{:#?}",
        check.diagnostics
    );
}

fn fragment_body(body: &str) -> String {
    SHADER
        .replace(
            "fn fragment()",
            "fn fragment(@builtin(position) pos: vec4f)",
        )
        .replace("return vec4<f32>(COLOR, 0.0, 0.0, 1.0);", body)
}

fn has_opcode(words: &[u32], opcode: u32) -> bool {
    instructions(words).any(|instruction| instruction[0] & 0xffff == opcode)
}

#[test]
fn local_constants_fold_calls_and_branches_in_both_stages() {
    let fixture = Fixture::quad();
    let mut session = Session::default();
    let fixed = fragment_body(
        "let seed = 0.75f;
         let light = tint(tint(seed)) + 0.25;
         let enabled = light >= 0.4;
         if enabled { return vec4f(light); }
         return vec4f(tint(pos.x));",
    )
    .replace(
        "return vertices[index];",
        "let size = 1.5f; return vertices[index] * tint(size);",
    );
    fixture.write("shaders/quad.huesl", &fixed);
    let optimized = fixture.check(&mut session);
    let literal = fragment_body("return vec4f(0.4375);")
        .replace("return vertices[index];", "return vertices[index] * 0.75;");
    fixture.write("shaders/quad.huesl", &literal);
    let baseline = fixture.check(&mut session);
    for stage in [
        "vertex_bindless",
        "vertex_fallback",
        "fragment_bindless",
        "fragment_fallback",
    ] {
        let words = shader_words(&optimized, stage);
        assert!(!has_opcode(&words, 57), "{stage} retained OpFunctionCall");
        assert!(
            !has_opcode(&words, 250),
            "{stage} retained OpBranchConditional"
        );
        assert!(has_float_constant(
            &words,
            if stage.starts_with("vertex") {
                0.75
            } else {
                0.4375
            }
        ));
        assert_eq!(words, shader_words(&baseline, stage), "{stage}");
    }
}

#[test]
fn keep_live_inputs_and_side_effects_and_check_dead_source() {
    let fixture = Fixture::quad();
    let mut session = Session::default();
    for init in ["let x = pos.x;", "var x = 1.0; x = pos.y;"] {
        let source = fragment_body(&format!(
            "{init} if x > 0.0 {{ return vec4f(tint(x)); }} return vec4f(0.0);"
        ));
        fixture.write("shaders/quad.huesl", &source);
        let check = fixture.check(&mut session);
        for stage in ["fragment_bindless", "fragment_fallback"] {
            let words = shader_words(&check, stage);
            assert!(has_opcode(&words, 57) && has_opcode(&words, 250));
        }
    }
    let side_effect = fragment_body("let v = write_color(0.5); return vec4f(v, color, 0.0, 1.0);")
        .replace(
            "@fragment",
            "var<private> color: f32;
        fn write_color(x: f32) -> f32 { color = x; return x; }
        @fragment",
        );
    fixture.write("shaders/quad.huesl", &side_effect);
    let check = fixture.check(&mut session);
    assert!(has_opcode(&shader_words(&check, "fragment_bindless"), 57));

    let invalid =
        fragment_body("let use_it = false; if use_it { return tint(true); } return vec4f(0.0);");
    fixture.write("shaders/quad.huesl", &invalid);
    assert!(
        fixture
            .check(&mut session)
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-R014")
    );
}

#[test]
fn specialization_does_not_turn_runtime_arithmetic_into_a_source_error() {
    let fixture = Fixture::quad();
    let source = SHADER
        .replace("@vertex", "fn amount() -> u32 { return 32u; }\n@vertex")
        .replace("vertices[index]", "vertices[index >> amount()]");
    fixture.write("shaders/quad.huesl", &source);
    let check = fixture.check(&mut Session::default());
    for stage in ["vertex_bindless", "vertex_fallback"] {
        let words = shader_words(&check, stage);
        assert!(has_entry(&words, 0));
    }
}

#[test]
fn pruning_removes_an_unused_texture_sample_but_preserves_draw_layout() {
    let fixture = Fixture::quad();
    fixture.write(
        "main.hue",
        "use pkg::shaders::quad; fn main() -> u32 { quad::draw_size() }",
    );
    let source = fragment_body(
        "let enabled = tint(0.0) > 0.0;
         if enabled { return textureSampleLevel(atlas, filtering, pos.xy, 0.0); }
         return vec4f(0.5);",
    )
    .replace(
        "@vertex",
        "@draw var atlas: texture_2d<f32>;\n@draw var filtering: sampler;\n@vertex",
    );
    fixture.write("shaders/quad.huesl", &source);
    let mut session = Session::default();
    let check = fixture.check(&mut session);
    for stage in ["fragment_bindless", "fragment_fallback"] {
        let words = shader_words(&check, stage);
        assert!(!has_opcode(&words, 88), "retained OpImageSampleExplicitLod");
        assert!(!has_opcode(&words, 25), "retained OpTypeImage");
    }
    let generated = check
        .sources
        .files
        .iter()
        .find(|f| f.path.ends_with("quad.huesl.generated.hue"))
        .unwrap();
    assert!(generated.text.contains("fn draw_size() -> u32 { 12 }"));
    fixture.write(
        "shaders/quad.huesl",
        &source.replace("tint(0.0)", "tint(pos.x)"),
    );
    let dynamic = fixture.check(&mut session);
    for stage in ["fragment_bindless", "fragment_fallback"] {
        assert!(has_opcode(&shader_words(&dynamic, stage), 88));
    }
}

#[test]
fn transitive_shader_edits_recompile_in_a_warm_session() {
    let fixture = Fixture::quad();
    let mut session = Session::default();
    session.set_proof_cache_path(fixture.0.join("proofs.json"));
    let cold = fixture.check(&mut session);
    let initial = shader_words(&cold, "fragment_bindless");
    assert_eq!(cold.project.shader_cache_hits, 0);
    let warm = fixture.check(&mut session);
    assert_eq!(initial, shader_words(&warm, "fragment_bindless"));
    assert!(warm.project.parse_cache_hits > 0);
    assert_eq!(warm.project.shader_cache_hits, 1);

    fixture.write("shaders/values.huesl", "pub const FACTOR: f32 = 0.25;\n");
    let edited = fixture.check(&mut session);
    assert_eq!(edited.project.shader_cache_hits, 0);
    let changed = shader_words(&edited, "fragment_bindless");
    let clean = shader_words(&fixture.check(&mut Session::default()), "fragment_bindless");
    assert_ne!(initial, changed);
    assert_eq!(clean, changed);
    assert!(has_float_constant(&changed, 0.1875));
    assert!(!has_float_constant(&changed, 0.375));
}

#[test]
fn shader_diagnostics_point_to_the_transitive_import() {
    let fixture = Fixture::quad();
    let mut session = Session::default();
    let initial = shader_words(&fixture.check(&mut session), "fragment_bindless");
    assert_eq!(fixture.check(&mut session).project.shader_cache_hits, 1);
    fixture.write("shaders/values.huesl", "const FACTOR: f32 = 0.5;\n");
    let check = fixture.check(&mut session);
    assert_eq!(check.project.shader_cache_hits, 0);
    let diagnostic = check
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "HUE-R014")
        .expect("expected shader diagnostic");
    assert!(diagnostic.message.contains("no public export `FACTOR`"));
    let source = &check.sources.files[diagnostic.span.file];
    assert!(source.path.ends_with("math.huesl"));
    assert_eq!(
        &source.text[diagnostic.span.start..diagnostic.span.end],
        "F"
    );
    assert!(diagnostic.related.iter().any(|related| {
        check.sources.files[related.span.file]
            .path
            .ends_with("api.hue")
    }));

    fixture.write("shaders/values.huesl", "pub const FACTOR: f32 = 0.5;\n");
    let restored = fixture.check(&mut session);
    assert_eq!(restored.project.shader_cache_hits, 1);
    assert_eq!(initial, shader_words(&restored, "fragment_bindless"));
}

#[test]
fn rejects_shader_import_cycles() {
    let fixture = Fixture::quad();
    fixture.write(
        "shaders/values.huesl",
        "use \"./math.huesl\"::{shade};\npub const FACTOR: f32 = 0.5;\n",
    );
    let check = fixture.check(&mut Session::default());
    assert!(check.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "HUE-R014" && diagnostic.message.contains("shader import cycle")
    }));
}

#[test]
fn rejects_same_stem_hue_and_shader_modules() {
    let fixture = Fixture::quad();
    fixture.write("shaders/quad.hue", "pub fn dummy() -> i32 { 0 }");
    let check = fixture.check(&mut Session::default());
    assert!(check.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "HUE-R003"
            && diagnostic.message.contains("quad.hue")
            && diagnostic.message.contains("quad.huesl")
    }));
}

#[test]
fn program_groups_stages_and_accepts_an_empty_draw_interface() {
    let fixture = Fixture::quad();
    fixture.write(
        "main.hue",
        r#"use pkg::shaders::quad;
fn main() -> u32 {
    let shader = quad::program();
    if shader.vertex_bindless[0] == shader.vertex_fallback[0] &&
       shader.fragment_bindless[0] == shader.fragment_fallback[0] {
        shader.draw_size
    } else { 1 }
}
"#,
    );
    fixture.write(
        "shaders/quad.huesl",
        r#"
@vertex fn vs() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs() -> @location(0) vec4f { return vec4f(1.0); }
"#,
    );
    let check = fixture.check(&mut Session::default());
    for stage in ["vertex", "fragment"] {
        assert_eq!(
            shader_words(&check, &format!("{stage}_bindless")),
            shader_words(&check, &format!("{stage}_fallback")),
        );
    }
}

#[test]
fn fragment_interface_errors_point_at_the_root_stage() {
    let fixture = Fixture::quad();
    let invalid = SHADER.replace("fn fragment()", "fn fragment(@location(2) uv: vec2f)");
    fixture.write("shaders/quad.huesl", &invalid);
    let check = fixture.check(&mut Session::default());
    let diagnostic = check
        .diagnostics
        .iter()
        .find(|d| d.code == "HUE-R014" && d.message.contains("fragment input @location(2)"))
        .expect("expected a varying mismatch");
    let source = &check.sources.files[diagnostic.span.file];
    assert!(source.path.ends_with("quad.huesl"));
    assert_eq!(diagnostic.span.start, invalid.find("@fragment").unwrap());
}

#[test]
fn constant_calls_are_typed_bounded_and_folded() {
    let fixture = Fixture::quad();
    let mut session = Session::default();
    fixture.write(
        "shaders/quad.huesl",
        &SHADER.replace("tint(0.75)", "tint(tint(0.75))"),
    );
    let folded = shader_words(&fixture.check(&mut session), "fragment_bindless");
    assert!(has_float_constant(&folded, 0.1875));
    // OpFunctionCall is 57. The imported helper is gone from this stage.
    assert!(!instructions(&folded).any(|op| op[0] & 0xffff == 57));
    for (expression, expected) in [
        (
            "const INNER = tint(0.75)",
            "unexpected const in initializer",
        ),
        ("tint(0.75, 0.25)", "'shade' expects 1 argument, found 2"),
        ("tint(true)", ""),
    ] {
        fixture.write(
            "shaders/quad.huesl",
            &SHADER.replace("tint(0.75)", expression),
        );
        let check = fixture.check(&mut session);
        assert!(
            check
                .diagnostics
                .iter()
                .any(|d| d.code == "HUE-R014" && d.message.contains(expected)),
            "{expression}: {:?}",
            check.diagnostics
        );
    }
    fixture.write("shaders/quad.huesl", SHADER);
    fixture.write(
        "shaders/math.huesl",
        "pub const fn shade(x: f32) -> f32 { return shade(x); }",
    );
    let check = fixture.check(&mut session);
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-R014" && d.message.contains("recursive const fn 'shade'"))
    );
}

#[test]
fn dxil_requires_explicit_installed_tool_and_preserves_existing_output() {
    let f=Fixture::quad();
    let input=f.0.join("shaders/quad.huesl");
    let out=f.0.join("quad.hdx");
    fs::write(&out,b"previous artifact").unwrap();
    let result=hue::dxil_artifact(&input,&f.0.join("shaders"),&out,&f.0.join("missing-dxc.exe"));
    assert!(result.unwrap_err().contains("absolute path"));
    assert_eq!(fs::read(out).unwrap(),b"previous artifact");
}

#[test]
#[ignore="requires HUE_TEST_DXC pointing to the installed SDK DXC"]
fn real_dxil_artifact_matches_spirv_draw_layout_and_is_deterministic() {
    let f=Fixture::quad();
    let input=f.0.join("shaders/quad.huesl");
    let root=f.0.join("shaders");
    let out=f.0.join("quad.hdx");
    let dxc=PathBuf::from(std::env::var_os("HUE_TEST_DXC").expect("installed DXC"));
    let vk=hue::shader_artifact(&input,&root).unwrap().0;
    let dx=hue::dxil_artifact(&input,&root,&out,&dxc).unwrap();
    for field in ["layout_id","draw_bytes"]{assert_eq!(vk[field],dx[field],"{field}");}
    let vk_resources=vk["resources"].as_array().unwrap();
    let dx_resources=dx["resources"].as_array().unwrap();
    assert_eq!(vk_resources.len(),dx_resources.len());
    let kinds=["buffer","texture","sampler"];
    for (v,d) in vk_resources.iter().zip(dx_resources){
        assert_eq!(v["name"],d["name"]);
        assert_eq!(v["offset"],d["offset"]);
        let kind=d["kind"].as_u64().unwrap() as usize;
        assert_eq!(v["kind"].as_str().unwrap(),kinds[kind]);
        assert_eq!(d["slot"].as_u64().unwrap()*4,d["offset"].as_u64().unwrap());
    }
    let bytes=fs::read(&out).unwrap();
    assert_eq!(&bytes[..4],b"HDX1");
    let word=|i:usize|u32::from_le_bytes(bytes[4*i..4*i+4].try_into().unwrap()) as usize;
    let first=32+12*word(4);
    let second=first+word(5);
    assert_eq!(&bytes[first..first+4],b"DXBC");
    assert_eq!(&bytes[second..second+4],b"DXBC");
    assert_eq!(second+word(6),bytes.len());
    assert_eq!(hue::dxil_artifact(&input,&root,&out,&dxc).unwrap(),dx);
    assert_eq!(fs::read(&out).unwrap(),bytes);
    let module=f.0.join("compiled.hue");
    let emitted=hue::dxil_module(&input,&root,&module,&dxc).unwrap();
    assert_eq!(emitted["artifact"],"Hue module");
    for field in ["layout_id","draw_bytes","resources","stages"] { assert_eq!(emitted[field],dx[field],"{field}"); }
    let expected_words=|stage:&[u8]| stage.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())).collect::<Vec<_>>();
    f.write("main.hue",&format!(r#"use pkg::compiled;
fn main()->i32 {{
    let p=compiled::program();
    let draw=compiled::pack(compiled::Draw {{ vertices: compiled::buffer(7) }});
    if p.vertex_dxil[0]==1128421444 && p.fragment_dxil[0]==1128421444 &&
       p.draw_size==4 && p.bindings[0].push_offset==0 && draw[0]==7 &&
       compiled::layout_id()=={} {{0}} else {{1}}
}}
"#,u64::from_str_radix(dx["layout_id"].as_str().unwrap(),16).unwrap()));
    let check=f.check(&mut Session::default());
    assert_eq!(shader_words(&check,"vertex_dxil"),expected_words(&bytes[first..second]));
    assert_eq!(shader_words(&check,"fragment_dxil"),expected_words(&bytes[second..]));
    let prior=fs::read(&module).unwrap();
    assert_eq!(hue::dxil_module(&input,&root,&module,&dxc).unwrap(),emitted);
    assert_eq!(fs::read(&module).unwrap(),prior);
    f.write("shaders/quad.huesl","invalid HueSL");
    assert!(hue::dxil_artifact(&input,&root,&out,&dxc).is_err());
    assert_eq!(fs::read(&out).unwrap(),bytes);
    assert!(hue::dxil_module(&input,&root,&module,&dxc).is_err());
    assert_eq!(fs::read(&module).unwrap(),prior);
}

#[test]
#[ignore="requires HUE_TEST_DXC pointing to the installed SDK DXC"]
fn direct_dxil_import_tracks_target_tool_and_transitive_source() {
    let f=Fixture::quad();
    let dxc=PathBuf::from(std::env::var_os("HUE_TEST_DXC").expect("installed DXC"));
    let cache=f.0.join("cache");
    let mut session=Session::default();
    session.set_shared_proof_cache_path(cache.join("proofs-v1.json"));
    session.set_shader_backend(hue::ShaderBackend::D3d12{dxc:dxc.clone()});
    f.write("main.hue",r#"use pkg::shaders::quad;
fn main()->i32 {
    let p=quad::program();
    let draw=quad::pack(quad::Draw { vertices: quad::buffer(7) });
    if p.vertex_dxil[0]==1128421444 && p.fragment_dxil[0]==1128421444 &&
       p.draw_size==4 && p.bindings[0].push_offset==0 && draw[0]==7 {0} else {1}
}
"#);
    let cold=f.check(&mut session);
    let vertex=shader_words(&cold,"vertex_dxil");
    let fragment=shader_words(&cold,"fragment_dxil");
    assert_eq!(vertex[0],0x43425844);
    let hit=f.check(&mut session);
    assert!(hit.project.shader_cache_hits>0);
    assert_eq!(shader_words(&hit,"fragment_dxil"),fragment);
    assert!(!f.0.join("shaders/quad.huesl.generated.hue").exists());
    let mut restarted=Session::one_shot();
    restarted.set_shared_proof_cache_path(cache.join("proofs-v1.json"));
    restarted.set_shader_backend(hue::ShaderBackend::D3d12{dxc:dxc.clone()});
    let restored=f.check(&mut restarted);
    assert!(restored.project.shader_cache_hits>0);
    assert_eq!(shader_words(&restored,"fragment_dxil"),fragment);
    let artifact=fs::read_dir(cache.join("shaders-v1")).unwrap().map(|e|e.unwrap().path())
        .find(|p|p.extension().is_some_and(|x|x=="huesh")).unwrap();
    let mut damaged=fs::read(&artifact).unwrap(); damaged[0]^=1; fs::write(&artifact,&damaged).unwrap();
    let mut repaired=Session::one_shot();
    repaired.set_shared_proof_cache_path(cache.join("proofs-v1.json"));
    repaired.set_shader_backend(hue::ShaderBackend::D3d12{dxc:dxc.clone()});
    let repaired=f.check(&mut repaired);
    assert_eq!(repaired.project.shader_cache_hits,0);
    assert_eq!(shader_words(&repaired,"fragment_dxil"),fragment);
    assert_ne!(fs::read(&artifact).unwrap(),damaged);
    f.write("shaders/values.huesl","pub const FACTOR: f32 = 0.25;\n");
    let edit=f.check(&mut session);
    assert_eq!(shader_words(&edit,"vertex_dxil"),vertex);
    assert_ne!(shader_words(&edit,"fragment_dxil"),fragment);
    assert_eq!(edit.project.shader_cache_hits,0);
    session.set_shader_backend(hue::ShaderBackend::D3d12{dxc:f.0.join("missing-dxc.exe")});
    let rejected=f.check(&mut session);
    assert!(rejected.diagnostics.iter().any(|e|e.code=="HUE-R014"&&e.message.contains("absolute path")));
    session.set_shader_backend(hue::ShaderBackend::Vulkan);
    f.write("main.hue","use pkg::shaders::quad; fn main()->u32 {let words=quad::vertex_bindless(); words[0]}");
    let vk=f.check(&mut session);
    assert_eq!(shader_words(&vk,"vertex_bindless")[0],119734787);
    assert!(vk.project.functions.iter().all(|e|e.function.name!="vertex_dxil"));
    session.set_shader_backend(hue::ShaderBackend::D3d12{dxc});
    f.write("shaders/values.huesl","invalid shader source");
    assert!(f.check(&mut session).diagnostics.iter().any(|e|e.code=="HUE-R014"));
}

#[test]
#[ignore="requires HUE_TEST_DXC pointing to the installed SDK DXC"]
fn gpu_backend_predicate_specializes_shader_access_and_scoped_imports() {
    let f=Fixture::quad();
    let dxc=PathBuf::from(std::env::var_os("HUE_TEST_DXC").expect("installed DXC"));
    f.write("main.hue",r#"fn main()->i32 {
    #if target_shader_backend("d3d12") {
        use pkg::shaders::quad::{vertex_dxil};
        #[assert(!target_shader_backend("vulkan"))];
        let words=vertex_dxil();
        if words[0]==1128421444 {0} else {1}
    } #else {
        use pkg::shaders::quad::{vertex_bindless};
        #[assert(target_shader_backend("vulkan"))];
        let words=vertex_bindless();
        if words[0]==119734787 {0} else {1}
    }
}
"#);
    let mut s=Session::default();
    s.set_shared_proof_cache_path(f.0.join("cache/proofs-v1.json"));
    for backend in [hue::ShaderBackend::Vulkan,hue::ShaderBackend::D3d12{dxc:dxc.clone()},hue::ShaderBackend::Vulkan,hue::ShaderBackend::D3d12{dxc}]{
        s.set_shader_backend(backend.clone());
        let check=f.check(&mut s);
        let name=if matches!(backend,hue::ShaderBackend::Vulkan){"vertex_bindless"}else{"vertex_dxil"};
        let word=if name=="vertex_bindless"{119734787}else{1128421444};
        assert_eq!(shader_words(&check,name)[0],word);
    }
    f.write("main.hue","fn main(){#[assert(!target_shader_backend(\"metal\"))];#[assert(target_shader_backend(\"d3d12\"))];}");
    assert!(f.check(&mut s).diagnostics.is_empty());
    f.write("main.hue","fn main(){let x=target_shader_backend(\"unknown_backend\");}");
    assert!(!f.check(&mut s).diagnostics.is_empty());
}

const DEPTH_ONLY:&str=include_str!("fixtures/huesl/depth_only.huesl");
const DEPTH_AS_COLOR_MACRO:&str=r#"
use std::render;
use pkg::shaders::quad;
@fn main()->i32 {
    let mut status:i32=0;
    let d=#render::open_offscreen[0,0,&mut status];
    if d.is_null(){return 1;}
    let state=render::RasterState{depth_compare:render::depth_off(),depth_write:0,
        blend_mode:render::blend_opaque(),cull_mode:render::cull_none(),front_face:render::front_ccw()};
    let mut pipeline:render::Pipeline=0;
    let program=quad::program();
    status=#render::target_raster_pipeline[d,program,&state,0,&mut pipeline];
    render::shutdown(d);status
}
"#;
fn depth_with_result(result:&str,tail:&str)->String{
    DEPTH_ONLY.replace("fn fragment(input:Out) {",&format!("fn fragment(input:Out) -> {result} {{"))
        .replace("    test_camera_fade(input.pos);","    test_camera_fade(input.pos);\n    return TEMP;")
        .replace("return TEMP;",&format!("return {tail};"))
}

#[test]
fn depth_void_is_distinct_typed_graphics_with_alpha_discard() {
    let f=Fixture::quad();let mut s=Session::default();
    s.set_shared_proof_cache_path(f.0.join("cache/proofs-v1.json"));
    f.write("shaders/quad.huesl",DEPTH_ONLY);
    f.write("main.hue",r#"use pkg::shaders::quad;
fn main()->i32 {
    let program:quad::DepthProgram=quad::program();
    if program.depth_fragment_bindless[0]==119734787 && program.depth_fragment_fallback[0]==119734787 {0}else{1}
}"#);
    let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let warm=f.check(&mut s);assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);
    assert!(warm.project.shader_cache_hits>0);
    for stage in ["depth_fragment_bindless","depth_fragment_fallback"]{
        let words=shader_words(&checked,stage);
        assert_eq!(words,shader_words(&warm,stage));
        assert!(has_opcode(&words,252)||has_opcode(&words,4416),"{stage} lost discard");
        // OpVariable storage class Output=3: a real void fragment exposes none.
        assert!(!instructions(&words).any(|op|op[0]&0xffff==59&&op.len()>=4&&op[3]==3),
            "{stage} unexpectedly declares fragment outputs");
    }
    let path=f.0.join("shaders/quad.huesl");
    let (report,packet)=hue::shader_artifact(&path,&f.0).unwrap();
    assert_eq!(&packet[..4],b"HSD1");assert_eq!(report["artifact"],"HSD1");assert_eq!(report["graphics_class"],"depth_only");
    let (again,bytes)=hue::shader_artifact(&path,&f.0).unwrap();
    assert_eq!(packet,bytes);assert_eq!(report,again);
    f.write("main.hue","use pkg::shaders::quad; fn main()->i32 {let p=quad::program(); i32(p.fragment_bindless[0])}");
    let wrong=f.check(&mut s);assert!(!wrong.diagnostics.is_empty(),"ordinary color fields unexpectedly available");
    // Same typed inputs/reflection, different output class. Cache cannot return
    // the previous DepthProgram after switching to/from ordinary color source.
    let color=depth_with_result("@location(0) vec4f","vec4f(1.0)");
    f.write("shaders/quad.huesl",&color);
    let (color_report,color_packet)=hue::shader_artifact(&path,&f.0).unwrap();
    assert_eq!(&color_packet[..4],b"HSP1");assert!(color_report.get("graphics_class").is_none());
    assert_ne!(color_report["layout_id"],report["layout_id"]);
    assert_eq!(color_report["resources"],report["resources"]);
    assert_eq!(color_report["draw_bytes"],report["draw_bytes"]);
    f.write("main.hue","use pkg::shaders::quad; fn main()->i32 {let p:quad::Program=quad::program(); if p.fragment_bindless[0]==119734787 {0}else{1}}");
    let ordinary=f.check(&mut s);assert!(ordinary.diagnostics.is_empty(),"{:#?}",ordinary.diagnostics);
    f.write("main.hue",DEPTH_AS_COLOR_MACRO);
    s.set_source_os(hue::target::SourceOs::Windows);
    let color_macro=f.check(&mut s);assert!(color_macro.diagnostics.is_empty(),"{:#?}",color_macro.diagnostics);
    f.write("shaders/quad.huesl",DEPTH_ONLY);
    let depth_macro=f.check(&mut s);assert!(depth_macro.diagnostics.iter().any(|d|
        d.message.contains("vertex_bindless")||d.message.contains("fragment_bindless")||
        d.message.contains("vertex_fallback")||d.message.contains("fragment_fallback")),"{:#?}",depth_macro.diagnostics);
    f.write("main.hue","use pkg::shaders::quad; fn main()->i32 {let p:quad::Program=quad::program(); if p.fragment_bindless[0]==119734787 {0}else{1}}");
    let retarget=f.check(&mut s);assert!(!retarget.diagnostics.is_empty(),"stale color Program after depth edit");
    f.write("main.hue","use pkg::shaders::quad; fn main()->i32 {let p:quad::DepthProgram=quad::program(); if p.depth_fragment_bindless[0]==119734787 {0}else{1}}");
    let repaired=f.check(&mut s);assert!(repaired.diagnostics.is_empty(),"{:#?}",repaired.diagnostics);
    assert_eq!(packet,hue::shader_artifact(&path,&f.0).unwrap().1);
    let mut restarted=Session::default();
    restarted.set_shared_proof_cache_path(f.0.join("cache/proofs-v1.json"));
    let persisted=f.check(&mut restarted);
    assert!(persisted.diagnostics.is_empty()&&persisted.project.shader_cache_hits>0,"{:#?}",persisted.diagnostics);
    for bad in [depth_with_result("@location(0) f32","0.5"),depth_with_result("@builtin(frag_depth) f32","0.5")]{
        f.write("shaders/quad.huesl",&bad);
        assert!(hue::shader_artifact(&path,&f.0).unwrap_err().contains("fragment output"),"non-void non-color output accepted");
    }
    let (prefix,_)=DEPTH_ONLY.split_once("@fragment").unwrap();
    let mismatched=format!("{prefix} struct Bad {{ @location(0) @interpolate(flat) packed_color:vec2u, }} @fragment fn fragment(input:Bad) {{ if input.packed_color.x!=0u {{ discard; }} }}");
    f.write("shaders/quad.huesl",&mismatched);
    assert!(hue::shader_artifact(&path,&f.0).unwrap_err().contains("must match a vertex output"));
    let mesh=include_str!("../examples/render_stages/src/triangle.huesl");
    f.write("shaders/quad.huesl",mesh);
    assert_eq!(&hue::shader_artifact(&path,&f.0).unwrap().1[..4],b"HSP1");
    let depth_mesh=mesh.replace("fn fragment() -> @location(0) vec4f { return ink; }","fn fragment() {}");
    assert_ne!(depth_mesh,mesh);
    f.write("shaders/quad.huesl",&depth_mesh);
    assert!(hue::shader_artifact(&path,&f.0).unwrap_err().contains("mesh stages are unsupported"));
}

#[test]
#[ignore="requires actual installed DXC; checks native void pixel shader, not GPU support"]
fn depth_void_dxc_is_real_pixel_stage_without_color_output(){
    let fixture=Fixture::quad();fixture.write("shaders/quad.huesl",DEPTH_ONLY);
    let input=fixture.0.join("shaders/quad.huesl");
    let dxc=PathBuf::from(std::env::var_os("HUE_TEST_DXC").expect("installed DXC"));
    let artifact=fixture.0.join("depth.hdx");
    let vk=hue::shader_artifact(&input,&fixture.0).unwrap().0;
    let dx=hue::dxil_artifact(&input,&fixture.0,&artifact,&dxc).unwrap();
    assert_eq!(dx["artifact"],"HDD1");assert_eq!(dx["graphics_class"],"depth_only");
    assert_eq!(dx["layout_id"],vk["layout_id"]);assert_eq!(dx["draw_bytes"],vk["draw_bytes"]);
    let bytes=fs::read(&artifact).unwrap();assert_eq!(&bytes[..4],b"HDD1");
    let u32_at=|word:usize|u32::from_le_bytes(bytes[word*4..word*4+4].try_into().unwrap())as usize;
    let header=32+u32_at(4)*12;let start=header+u32_at(5);
    assert_eq!(bytes.len(),start+u32_at(6));assert_eq!(&bytes[start..start+4],b"DXBC");
    let ps=fixture.0.join("depth-ps.dxil");fs::write(&ps,&bytes[start..]).unwrap();
    let dis=std::process::Command::new(&dxc).arg("-dumpbin").arg(&ps).output().unwrap();
    assert!(dis.status.success(),"{}",String::from_utf8_lossy(&dis.stderr));
    let text=String::from_utf8_lossy(&dis.stdout);
    assert!(text.contains("dx.op.discard")&&!text.contains("dx.op.storeOutput")&&!text.contains("SV_Target"),"{text}");
    let module=fixture.0.join("depth.hue");
    hue::dxil_module(&input,&fixture.0,&module,&dxc).unwrap();
    let generated=fs::read_to_string(module).unwrap();
    assert!(generated.contains("pub struct DepthProgram")&&generated.contains("pub depth_fragment_dxil:")&&!generated.contains("pub fragment_dxil:"));
    let mut session=Session::default();
    session.set_source_os(hue::target::SourceOs::Windows);
    session.set_shader_backend(hue::ShaderBackend::D3d12{dxc:dxc.clone()});
    fixture.write("main.hue",DEPTH_AS_COLOR_MACRO);
    let bad=fixture.check(&mut session);assert!(bad.diagnostics.iter().any(|d|
        d.message.contains("vertex_dxil")||d.message.contains("fragment_dxil")),"{:#?}",bad.diagnostics);
    fixture.write("shaders/quad.huesl",&depth_with_result("@location(0) vec4f","vec4f(1.0)"));
    let good=fixture.check(&mut session);assert!(good.diagnostics.is_empty(),"{:#?}",good.diagnostics);
}
