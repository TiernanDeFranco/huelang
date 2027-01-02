//! A portable compute entry is a map, with no cross-invocation state.
//! Emit both implementations from the same checked scalar IR.
use super::{
    ShaderError, Source, checked, emit_words, optimize,
    text::{self, Edit},
    write_stage,
};
use naga::{BinaryOperator as Op, Expression as E, Literal, Module, ShaderStage, Statement as S};
use std::fmt::Write;

pub(super) struct Kernel {
    pub hue: String,
    pub words: Vec<u32>,
    pub width: u32,
    pub resident: Option<super::resident::Reflection>,
}

pub(super) struct LoweredKernel {
    pub module: Module,
    pub source: Source,
    pub cpu: String,
    pub width: u32,
}

pub(super) enum LoweredCompute {
    Map(LoweredKernel),
    Resident(super::resident::Resident),
}
pub(super) fn compile(source: &Source) -> Result<Option<Kernel>, ShaderError> {
    let Some(kernel) = lower(source)? else { return Ok(None); };
    match kernel {
        LoweredCompute::Map(kernel)=>{
            let words=write_stage(kernel.module,&kernel.source,ShaderStage::Compute)?;
            let hue=generated(kernel.cpu,kernel.width,&words);
            Ok(Some(Kernel{hue,words,width:kernel.width,resident:None}))
        }
        LoweredCompute::Resident(kernel)=>kernel.compile(source).map(Some),
    }
}

pub(super) fn lower(source: &Source) -> Result<Option<LoweredCompute>, ShaderError> {
    let tokens = text::lex(source)?;
    let Some(i) = tokens
        .windows(2)
        .position(|w| w[0].text == "@" && w[1].text == "compute")
    else {
        return Ok(None);
    };
    // An actual WGSL compute entry has a builtin argument attribute. The
    // old scalar map path keeps its exact syntax and typed CPU generation.
    if let Some(j)=tokens[i..].iter().position(|t|t.text=="fn") {
        let j=i+j;
        if tokens.get(j+2).is_some_and(|t|t.text=="(")&&
           tokens.get(j+3).is_some_and(|t|t.text=="@") {
            return super::resident::lower(source).map(|kernel|Some(LoweredCompute::Resident(kernel)));
        }
    }
    let at = tokens[i].start;
    let invalid = || {
        source.error(
            at,
            "expected @compute @workgroup_size(1..256) fn map(value: u32, index: u32) -> u32",
        )
    };
    let Some([_, _, attr, group, open, size, close, func, name, ..]) = tokens.get(i..) else {
        return Err(invalid());
    };
    if (attr.text, group.text, open.text, close.text, func.text)
        != ("@", "workgroup_size", "(", ")", "fn")
    {
        return Err(invalid());
    }
    let width = size
        .text
        .trim_end_matches('u')
        .parse::<u32>()
        .ok()
        .filter(|v| (1..=256).contains(v))
        .ok_or_else(invalid)?;
    let mut lowered = source.edit(vec![Edit {
        range: at..func.start,
        text: String::new(),
    }]);
    let wrapper = format!(
        r#"
@group(0) @binding(0) var<storage,read> _huesl_input: array<u32>;
@group(0) @binding(1) var<storage,read_write> _huesl_output: array<u32>;
struct _huesl_range {{ count: u32 }}
var<immediate> _huesl_count: _huesl_range;
@compute @workgroup_size({width})
fn _huesl_dispatch(@builtin(global_invocation_id) id: vec3u) {{
    if id.x < _huesl_count.count {{
        _huesl_output[id.x] = {}(_huesl_input[id.x], id.x);
    }}
}}"#,
        name.text
    );
    lowered.append_generated(&wrapper, source, at);
    let mut module = naga::front::wgsl::parse_str(&lowered.text).map_err(|e| {
        let offset = e
            .labels()
            .find_map(|(s, _)| s.to_range())
            .map_or(at, |r| r.start);
        lowered.error(offset, e.message())
    })?;
    checked(&module, &lowered)?;
    if module.entry_points.len() != 1
        || module.global_variables.len() != 3
        || !module.overrides.is_empty()
    {
        return Err(invalid());
    }
    let cpu = host(&module, name.text).ok_or_else(||source.error(at,
        "portable compute requires a straight-line u32 map with immutable locals, arithmetic (+, -, *), bitwise operations, shifts, min or max"))?;
    optimize::specialize(&mut module);
    Ok(Some(LoweredCompute::Map(LoweredKernel { module, source: lowered, cpu, width })))
}

// compute_spirv is the original generated entry name. Its words carry
// SPIR-V, Metal HMC1, or D3D12 HDC1 for the same std::render::compute API.
pub(super) fn generated(mut result: String,width:u32,words:&[u32])->String{
    emit_words(&mut result, "compute", "spirv", words);
    writeln!(result, "pub fn workgroup_size() -> u32 {{ {width} }}").unwrap();
    result.push_str(
        r#"
pub fn cpu(value: u32, index: u32) -> u32 {
    trusted C(value, index) -> u32 effects: [] { return huesl_map(value, index); }
}

pub fn run_cpu(capacity: u32, data: &[u32], output: &mut [u32]) -> i32
    req: [Disjoint(data, data.len(), output, output.len())]
{
    trusted C(capacity, data, output) -> i32 effects: [Read(data), Write(output)] {
        uint32_t i;
        if (data_len != output_len) return -1;
        if (!capacity || data_len > capacity) return -5;
        for (i = 0; i < data_len; ++i)
            output_data[i] = huesl_map(data_data[i], i);
        return 0;
    }
}
"#,
    );
    result
}

// Name intermediate scalar values once to keep the size linear even when a
// consumer repeatedly squares the previous value. Never splice source tokens.
pub(super) fn host(module: &Module, name: &str) -> Option<String> {
    let (_, f) = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some(name))?;
    let S::Return { value: Some(value) } = f.body.last()? else {
        return None;
    };
    if !f
        .body
        .iter()
        .all(|s| matches!(s, S::Emit(_) | S::Return { .. }))
        || !f.local_variables.is_empty()
    {
        return None;
    }
    let mut result = String::from(
        "trusted C {\nstatic inline uint32_t huesl_map(uint32_t value, uint32_t index) {\n",
    );
    for (h, expr) in f.expressions.iter() {
        let code = match *expr {
            E::FunctionArgument(0) => "value".into(),
            E::FunctionArgument(1) => "index".into(),
            E::Literal(Literal::U32(v)) => format!("{v}u"),
            E::Constant(c) => match module.global_expressions[module.constants[c].init] {
                E::Literal(Literal::U32(v)) => format!("{v}u"),
                _ => return None,
            },
            E::Binary { op, left, right } => {
                let operator = match op {
                    Op::Add => "+",
                    Op::Subtract => "-",
                    Op::Multiply => "*",
                    Op::And => "&",
                    Op::InclusiveOr => "|",
                    Op::ExclusiveOr => "^",
                    Op::ShiftLeft => "<<",
                    Op::ShiftRight => ">>",
                    _ => return None,
                };
                let rhs = if matches!(op, Op::ShiftLeft | Op::ShiftRight) {
                    format!("(v{} & 31u)", right.index())
                } else {
                    format!("v{}", right.index())
                };
                format!("v{} {operator} {rhs}", left.index())
            }
            E::Math {
                fun,
                arg,
                arg1: Some(b),
                ..
            } => {
                let test = match fun {
                    naga::MathFunction::Min => "<",
                    naga::MathFunction::Max => ">",
                    _ => return None,
                };
                let (a, b) = (arg.index(), b.index());
                format!("v{a} {test} v{b} ? v{a} : v{b}")
            }
            _ => return None,
        };
        writeln!(result, "const uint32_t v{} = {code};", h.index()).unwrap();
    }
    writeln!(result, "return v{};\n}}\n}}", value.index()).unwrap();
    Some(result)
}
