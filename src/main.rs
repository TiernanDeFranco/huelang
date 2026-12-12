use hue::{Check, Session, Settings, diag::Sources, ir::Terminator, syntax};
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf, process::ExitCode};

const USAGE: &str = "Hue frontend
Usage: hue <lex|parse|expand|check|ir|verify> <file-or-project> [options]
  --json                       Emit structured JSON
  --timings                    Report phase times and verification cache counts
  --repeat N                   Check N times in one session
  --dot                        Emit CFGs as Graphviz DOT (ir only)
  --assume-allocation-success  Verify allocation's normal path under this build assumption";

fn main() -> ExitCode {
    match run() {
        Ok(ok) => {
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(message) => {
            eprintln!("{message}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool, String> {
    let mut args = env::args_os().skip(1);
    let Some(command) = args.next() else {
        println!("{USAGE}");
        return Ok(true);
    };
    let command = command.to_str().ok_or("command must be UTF-8")?;
    if matches!(command, "--help" | "-h" | "help") {
        println!("{USAGE}");
        return Ok(true);
    }
    if command == "--version" {
        println!("hue {}", env!("CARGO_PKG_VERSION"));
        return Ok(true);
    }
    if !matches!(
        command,
        "lex" | "parse" | "expand" | "check" | "ir" | "verify"
    ) {
        return Err(format!("unknown command '{command}'"));
    }
    let mut path = None;
    let mut json = false;
    let mut dot = false;
    let mut timings = false;
    let mut repeat = 1;
    let mut settings = Settings::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") => json = true,
            Some("--dot") => dot = true,
            Some("--timings") => timings = true,
            Some("--assume-allocation-success") => settings.assume_allocation_success = true,
            Some("--repeat") => {
                repeat = args
                    .next()
                    .and_then(|n| n.to_str()?.parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .ok_or("--repeat needs a positive integer")?;
            }
            Some(flag) if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err("expected one entry file or project directory".into()),
        }
    }
    let path = path.ok_or("missing entry path")?;
    if dot && (command != "ir" || json) {
        return Err("--dot requires ir and cannot be combined with --json".into());
    }

    if matches!(command, "lex" | "parse") {
        if timings || repeat != 1 || settings.assume_allocation_success {
            return Err(
                "timing, repeat and allocation options require expand, check, ir or verify".into(),
            );
        }
        let text = fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        let mut sources = Sources::default();
        let file = sources.add(path, text);
        let source = &sources.files[file].text;
        let (tokens, mut diagnostics) = syntax::lex(file, source);
        let output = if command == "lex" {
            let entries: Vec<_> = tokens.iter().map(|token| {
                json!({"kind": format!("{:?}", token.kind), "span": token.span, "text": &source[token.span.start..token.span.end]})
            }).collect();
            if !json {
                for token in &entries {
                    println!(
                        "{} {} {:?}",
                        token["span"],
                        token["kind"].as_str().unwrap(),
                        token["text"].as_str().unwrap()
                    );
                }
            }
            Value::Array(entries)
        } else {
            let (module, parse_diagnostics) = syntax::parse_tokens(&tokens, source);
            diagnostics.extend(parse_diagnostics);
            let ast = format!("{module:#?}");
            if !json {
                println!("{ast}");
            }
            Value::String(ast)
        };
        if json {
            let diagnostics: Vec<_> = diagnostics.iter().map(|d| d.json(&sources)).collect();
            println!("{}", json!({"diagnostics":diagnostics,"output":output}));
        } else {
            for diagnostic in &diagnostics {
                eprint!("{}", diagnostic.render(&sources));
            }
        }
        return Ok(diagnostics.is_empty());
    }

    let mut session = Session::default();
    let mut measurements = Vec::new();
    let mut last = None;
    for pass in 1..=repeat {
        let result = session.check(&path, settings);
        if timings {
            let measured = measure(&result);
            if !json {
                let t = &result.timings;
                eprintln!(
                    "pass {pass}  load {:.3} ms  std discovery {:.3} ms  lex {:.3} ms  parse {:.3} ms  resolve {:.3} ms  types {:.3} ms  verify {:.3} ms  verify cache {} hit / {} miss  parse cache {} hit / {} miss  type cache {} hit / {} miss  macro cache {} hit / {} miss  std proof cache {} hit / {} miss  cache {:.3} ms  diagnostics {:.3} ms",
                    ms(t.load),
                    ms(t.std_discovery),
                    ms(t.lex),
                    ms(t.parse),
                    ms(t.resolve),
                    ms(t.types),
                    ms(t.verify),
                    result.cache.hits,
                    result.cache.misses,
                    result.project.parse_cache_hits,
                    result.project.parse_cache_misses,
                    result.type_cache.hits,
                    result.type_cache.misses,
                    result.project.expansion_cache_hits,
                    result.project.expansion_cache_misses,
                    result.std_cache.hits,
                    result.std_cache.misses,
                    ms(t.cache),
                    ms(t.diagnostics),
                );
            }
            measurements.push(measured);
        }
        last = Some(result);
    }
    let result = last.unwrap();
    let ok = result.diagnostics.is_empty();
    let waiver_count: usize = result
        .reports
        .iter()
        .map(|report| report.waived.len())
        .sum();
    let status = if !ok {
        "REJECTED"
    } else if waiver_count > 0 || settings.assume_allocation_success {
        "CONDITIONAL"
    } else {
        "VERIFIED"
    };
    let verification: Vec<_> = result.reports.iter().enumerate().map(|(id, report)| {
        let mut entry = json!({"function": qualified_name(&result, id), "unsafe_fn": result.functions[id].signature.unsafe_fn, "proven":report.proven,"states":report.states,
            "errors": report.diagnostics.len(), "waived":report.waived.len(),"summary": result.summaries[id],"direct_effects":result.functions[id].effects,"callees":result.functions[id].callees.iter().map(|&callee| qualified_name(&result, callee)).collect::<Vec<_>>()});
        if command == "verify" {
            entry["proven_sites"] = json!(report.proven_sites);
            let signature = &result.functions[id].signature;
            let predicates = |expressions: &[hue::ir::Expr]| -> Vec<_> {
                expressions.iter().map(|expr| {
                    let span = expr.span;
                    &result.sources.files[span.file].text[span.start..span.end]
                }).collect()
            };
            entry["requires"] = json!(predicates(&signature.requires));
            entry["inferred_ensures"] = json!(result.inferred_contracts[id].as_slice());
            entry["verified_ensures"] = if result.summaries[id].status == hue::VerificationStatus::Verified {
                json!(predicates(&signature.ensures))
            } else {
                Value::Array(Vec::new())
            };
        }
        entry
    }).collect();
    if json {
        let diagnostics: Vec<_> = result
            .diagnostics
            .iter()
            .map(|d| d.json(&result.sources))
            .collect();
        let waived: Vec<_> = result
            .reports
            .iter()
            .flat_map(|report| &report.waived)
            .map(|d| {
                let mut entry = d.json(&result.sources);
                entry["severity"] = "warning".into();
                entry["waived"] = true.into();
                entry
            })
            .collect();
        let mut response = json!({"ok":ok,"status":status,"diagnostics":diagnostics,"waived":waived,"verification":verification,
            "assume_allocation_success":settings.assume_allocation_success});
        let target = match result.project.target {
            hue::resolve::TargetKind::Hosted => "hosted",
            hue::resolve::TargetKind::Freestanding => "freestanding",
        };
        let allocator = if let Some(selection) = &result.project.allocator {
            json!({"kind":"custom","path":selection.path,"span":selection.span})
        } else if result.project.target == hue::resolve::TargetKind::Hosted {
            json!({"kind":"target_default"})
        } else {
            Value::Null
        };
        response["configuration"] = json!({"target":target,"allocator":allocator});
        if timings {
            response["timings"] = Value::Array(measurements);
        }
        if command == "verify" {
            let layers: Vec<Vec<Vec<_>>> = result
                .verification_layers
                .iter()
                .map(|layer| {
                    layer
                        .iter()
                        .map(|group| {
                            group
                                .iter()
                                .map(|&id| qualified_name(&result, id))
                                .collect()
                        })
                        .collect()
                })
                .collect();
            response["verification_layers"] = json!(layers);
        }
        if command == "expand" {
            let expansions: Vec<_> = result
                .project
                .expansions
                .iter()
                .map(|expansion| {
                    let mut item = serde_json::to_value(expansion).expect("serialize expansion");
                    item["text"] = result.sources.files[expansion.generated_file]
                        .text
                        .as_str()
                        .into();
                    item["origins"] = result.sources.expansion_origins(expansion.generated_file);
                    item
                })
                .collect();
            response["expansions"] = json!(expansions);
        }
        if command == "ir" {
            response["ir"] = format!("{:#?}", result.functions).into();
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&response).expect("serialize frontend output")
        );
    } else {
        for diagnostic in &result.diagnostics {
            eprint!("{}", diagnostic.render(&result.sources));
        }
        for diagnostic in result.reports.iter().flat_map(|report| &report.waived) {
            eprint!(
                "{}",
                diagnostic
                    .render(&result.sources)
                    .replacen("error[", "warning[", 1)
            );
        }
        if command == "expand" {
            for expansion in &result.project.expansions {
                let generated = &result.sources.files[expansion.generated_file];
                println!("{}\n{}", generated.path.display(), generated.text);
            }
        } else if command == "ir" && dot {
            print_dot(&result);
        } else if command == "ir" {
            for function in &result.functions {
                println!("{}\n{function:#?}", qualified_name(&result, function.id));
            }
        } else if command == "verify" {
            if settings.assume_allocation_success {
                println!("Assumption: heap allocations succeed.");
            }
            for &id in result.verification_layers.iter().flatten().flatten() {
                let report = &result.reports[id];
                let status = if !report.diagnostics.is_empty() {
                    "REJECTED"
                } else if !report.waived.is_empty() {
                    "UNSAFE ASSUMPTIONS"
                } else {
                    "PROVEN"
                };
                println!(
                    "{}: {} ({} obligations proved, {} waived, {} states)",
                    qualified_name(&result, id),
                    status,
                    report.proven,
                    report.waived.len(),
                    report.states
                );
            }
        } else if ok {
            let waived: usize = result
                .reports
                .iter()
                .map(|report| report.waived.len())
                .sum();
            println!(
                "Checked {} function(s), {} waived obligation(s){}.",
                result.functions.len(),
                waived,
                if settings.assume_allocation_success {
                    " with allocation success assumed"
                } else {
                    ""
                }
            );
        }
    }
    Ok(ok)
}

fn ms(duration: std::time::Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn measure(result: &Check) -> Value {
    let t = result.timings;
    json!({"load_ms":ms(t.load),"std_discovery_ms":ms(t.std_discovery),"cache_ms":ms(t.cache),"diagnostics_ms":ms(t.diagnostics),"lex_ms":ms(t.lex),"parse_ms":ms(t.parse),"resolve_ms":ms(t.resolve),
        "type_ms":ms(t.types),"verify_ms":ms(t.verify),"cache_hits":result.cache.hits,"cache_misses":result.cache.misses,"parse_cache_hits":result.project.parse_cache_hits,"parse_cache_misses":result.project.parse_cache_misses,"type_cache_hits":result.type_cache.hits,"type_cache_misses":result.type_cache.misses,"expansion_cache_hits":result.project.expansion_cache_hits,"expansion_cache_misses":result.project.expansion_cache_misses,"std_verify_hits":result.std_cache.hits,"std_verify_misses":result.std_cache.misses,"std_portable_hits":result.std_portable_hits})
}

fn qualified_name(result: &Check, id: usize) -> String {
    let entry = &result.project.functions[id];
    format!(
        "{}::{}",
        result.project.qualified_module(entry.module),
        entry.function.name
    )
}

fn print_dot(result: &Check) {
    println!("digraph hue {{");
    for function in &result.functions {
        let id = function.id;
        println!("  subgraph cluster_{id} {{");
        let label = qualified_name(result, id);
        println!("    label={label:?};");
        for (block, data) in function.blocks.iter().enumerate() {
            let label = format!("b{block} ({} instr)", data.instructions.len());
            println!("    f{id}b{block} [label={label:?}];");
            match &data.end {
                Terminator::Goto(dest) => println!("    f{id}b{block} -> f{id}b{dest};"),
                Terminator::Branch { yes, no, .. } => {
                    println!("    f{id}b{block} -> f{id}b{yes} [label=\"true\"];");
                    println!("    f{id}b{block} -> f{id}b{no} [label=\"false\"];");
                }
                Terminator::Return(_) | Terminator::Unreachable => {}
            }
        }
        println!("  }}");
    }
    println!("}}");
}
