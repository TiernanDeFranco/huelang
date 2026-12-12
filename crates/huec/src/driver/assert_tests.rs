use hue::{
    Session, Settings,
    diag::{Diagnostic, Sources, Span},
    syntax::{self, Token, TokenKind},
};
use serde_json::json;
use std::{collections::BTreeMap, ffi::OsString, fs, ops::Range, path::PathBuf};

const USAGE: &str = "Usage: hue test FILE.hue [--json]\nChecks isolated #assert_fail[\"HUE-M001\": { ... }] blocks without building or running them. Omit the code to discover it.";

struct Case {
    expected: Option<String>,
    header: Span,
    body: Range<usize>,
}

fn bad(span: Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::error("HUE-TEST001", message, span)
}

fn token_text(source: &str, token: Token) -> &str {
    &source[token.span.start..token.span.end]
}

fn expect(
    tokens: &[Token],
    cursor: &mut usize,
    kind: TokenKind,
    message: &'static str,
) -> Result<Token, Diagnostic> {
    let token = tokens
        .get(*cursor)
        .or_else(|| tokens.last())
        .copied()
        .expect("lexer supplies EOF");
    if token.kind != kind {
        return Err(bad(token.span, message));
    }
    *cursor += 1;
    Ok(token)
}

fn parse_expected(source: &str, tokens: &[Token], at: &mut usize) -> Result<String, Diagnostic> {
    use TokenKind::*;
    let expected = expect(tokens, at, Text, "Expected a quoted Hue diagnostic code")?;
    let text = token_text(source, expected);
    let code = text.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
    let Some(code) = code.filter(|code| {
        code.strip_prefix("HUE-").is_some_and(|suffix| {
            suffix.len() >= 4
                && suffix.as_bytes()[0].is_ascii_uppercase()
                && suffix
                    .as_bytes()
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && suffix
                    .as_bytes()
                    .iter()
                    .rev()
                    .take(3)
                    .all(u8::is_ascii_digit)
        })
    }) else {
        return Err(bad(
            expected.span,
            "Expected a Hue diagnostic code such as \"HUE-M001\"",
        ));
    };
    Ok(code.into())
}

fn cases(source: &str, tokens: &[Token]) -> Result<Vec<Case>, Diagnostic> {
    use TokenKind::*;
    let mut tests = Vec::new();
    let mut at = 0;
    while tokens[at].kind != Eof {
        let hash = expect(
            tokens,
            &mut at,
            Hash,
            "Expected a top-level #assert_fail block",
        )?;
        let name = expect(tokens, &mut at, Ident, "Expected assert_fail after #")?;
        if token_text(source, name) != "assert_fail" {
            return Err(bad(
                name.span,
                "Only #assert_fail blocks are allowed in this test file",
            ));
        }
        let bracket = tokens[at].kind == LBracket;
        let expected = if bracket {
            at += 1;
            let expected = if tokens[at].kind == Colon {
                Option::None
            } else {
                Some(parse_expected(source, tokens, &mut at)?)
            };
            expect(
                tokens,
                &mut at,
                Colon,
                "Expected ':' before the isolated test block",
            )?;
            expected
        } else if tokens[at].kind == LParen {
            at += 1;
            let expected = parse_expected(source, tokens, &mut at)?;
            expect(
                tokens,
                &mut at,
                RParen,
                "Expected ')' after the diagnostic code",
            )?;
            Some(expected)
        } else {
            Option::None
        };
        let open = expect(
            tokens,
            &mut at,
            LBrace,
            "Expected '{' to open the isolated test block",
        )?;
        let mut depth = 1;
        let close = loop {
            let token = tokens[at];
            at += 1;
            match token.kind {
                LBrace => depth += 1,
                RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        break token;
                    }
                }
                Eof => return Err(bad(open.span, "Unclosed #assert_fail block")),
                _ => {}
            }
        };
        tests.push(Case {
            expected,
            header: hash.span.join(open.span),
            body: open.span.end..close.span.start,
        });
        if bracket {
            expect(
                tokens,
                &mut at,
                RBracket,
                "Expected ']' after the isolated test block",
            )?;
        }
        if tokens[at].kind == Semi {
            at += 1;
        }
    }
    if tests.is_empty() {
        return Err(bad(tokens[at].span, "No #assert_fail blocks found"));
    }
    Ok(tests)
}

fn isolated_source(source: &str, body: &Range<usize>) -> String {
    // Preserve file offsets and lines, but never load sibling test blocks.
    let mut padding: Vec<u8> = source.as_bytes()[..body.start]
        .iter()
        .map(|&byte| {
            if matches!(byte, b'\r' | b'\n' | b'\t') {
                byte
            } else {
                b' '
            }
        })
        .collect();
    padding.extend_from_slice(&source.as_bytes()[body.clone()]);
    String::from_utf8(padding).expect("ASCII prefix plus a token-delimited UTF-8 block")
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<bool, String> {
    let mut path = None;
    let mut json_output = false;
    for arg in args {
        if arg == "--help" || arg == "-h" {
            println!("{USAGE}");
            return Ok(true);
        } else if arg == "--json" {
            json_output = true;
        } else if path.is_none() && !arg.to_string_lossy().starts_with('-') {
            path = Some(PathBuf::from(arg));
        } else {
            return Err(USAGE.into());
        }
    }
    let path = path.ok_or(USAGE)?;
    if path.extension().and_then(|ext| ext.to_str()) != Some("hue") || !path.is_file() {
        return Err(format!(
            "Expected an existing .hue test file: {}",
            path.display()
        ));
    }
    let source = fs::read_to_string(&path)
        .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
    let mut sources = Sources::default();
    sources.add(path.clone(), source.clone());
    let (tokens, lex_errors) = syntax::lex(0, &source);
    let mut diagnostics = Vec::new();
    let mut results = Vec::new();
    match cases(&source, &tokens) {
        Err(error) => diagnostics.push(error),
        Ok(tests) => {
            diagnostics.extend(lex_errors.into_iter().filter(|error| {
                !tests
                    .iter()
                    .any(|case| case.body.contains(&error.span.start))
            }));
            if diagnostics.is_empty() {
                for case in tests {
                    let checked = Session::check_entry_text(
                        &path,
                        Settings::default(),
                        &BTreeMap::new(),
                        isolated_source(&source, &case.body),
                    );
                    let root = checked.project.modules.first().map(|module| module.file);
                    let actual_code = match checked.diagnostics.as_slice() {
                        [error]
                            if Some(error.span.file) == root
                                && case.body.start <= error.span.start
                                && error.span.start <= case.body.end =>
                        {
                            Some(error.code.as_str())
                        }
                        _ => None,
                    };
                    let status = match (case.expected.as_deref(), actual_code) {
                        (Some(expected), Some(actual)) if expected == actual => "EXPECTED_FAILURE",
                        (None, Some(_)) => "FAILURE_FOUND",
                        _ if checked.diagnostics.is_empty() => "UNEXPECTED_SUCCESS",
                        (None, None) if checked.diagnostics.len() > 1 => "AMBIGUOUS_FAILURE",
                        _ => "WRONG_DIAGNOSTIC",
                    };
                    let actual: Vec<_> = checked
                        .diagnostics
                        .iter()
                        .map(|error| error.json(&checked.sources))
                        .collect();
                    results.push(json!({
                        "status": status, "expected_code": case.expected, "actual_code": actual_code,
                        "location": sources.location(case.header), "diagnostics": actual,
                    }));
                }
            }
        }
    }
    let passed = results
        .iter()
        .filter(|test| {
            matches!(
                test["status"].as_str(),
                Some("EXPECTED_FAILURE" | "FAILURE_FOUND")
            )
        })
        .count();
    let ok = diagnostics.is_empty() && !results.is_empty() && passed == results.len();
    if json_output {
        let diagnostics: Vec<_> = diagnostics
            .iter()
            .map(|error| error.json(&sources))
            .collect();
        println!(
            "{}",
            json!({"ok":ok, "passed":passed, "tests":results,"diagnostics":diagnostics})
        );
    } else {
        for error in diagnostics {
            eprintln!("{}: {}", error.code, error.message);
        }
        for test in &results {
            let line = test["location"]["line"].as_u64().unwrap_or(0);
            println!(
                "{}:{line}: {} ({})",
                path.display(),
                test["status"].as_str().unwrap_or_default(),
                test["expected_code"]
                    .as_str()
                    .or_else(|| test["actual_code"].as_str())
                    .unwrap_or("no single code")
            );
            if test["status"] != "EXPECTED_FAILURE" {
                for diagnostic in test["diagnostics"].as_array().into_iter().flatten() {
                    println!(
                        "  {}: {}",
                        diagnostic["code"].as_str().unwrap_or_default(),
                        diagnostic["message"].as_str().unwrap_or_default()
                    );
                }
            }
        }
        println!("{passed}/{} expected-failure blocks passed.", results.len());
    }
    Ok(ok)
}
