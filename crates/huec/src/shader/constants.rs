use super::text::{Edit, ShaderError, Source, Token, is_ident, lex};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::ops::Range;

const MAX_CALL_DEPTH: usize = 32;
const MAX_SPECIALIZATIONS: usize = 1024;
const MAX_GENERATED_BYTES: usize = 1024 * 1024;

struct Parameter<'a> {
    name: &'a str,
    kind: &'a str,
}

struct ConstFunction<'a> {
    parameters: Vec<Parameter<'a>>,
    result: &'a str,
    expression: Range<usize>,
}

struct Constant {
    start: usize,
    expression: Range<usize>,
}

pub(super) fn specialize(source: Source) -> Result<Source, ShaderError> {
    let tokens = lex(&source)?;
    let mut depth = 0usize;
    let mut functions = BTreeMap::new();
    let mut constants = Vec::new();
    let mut edits = Vec::new();

    for (index, token) in tokens.iter().enumerate() {
        match token.text {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            "const" if depth == 0 => {
                if tokens
                    .get(index + 1)
                    .is_some_and(|token| token.text == "fn")
                {
                    let (name, function) = parse_function(&source, &tokens, index + 2)?;
                    if functions.insert(name, function).is_some() {
                        return Err(
                            source.error(token.start, format!("duplicate const fn '{name}'"))
                        );
                    }
                    edits.push(Edit {
                        range: token.start..token.end,
                        text: String::new(),
                    });
                } else if let Some(expression) = constant_expression(&tokens, index + 1) {
                    // One initializer is one edit. An accidental second declaration
                    // (often a missing semicolon) must never become a nested edit.
                    if let Some(nested) = tokens[expression.clone()]
                        .iter()
                        .find(|t| t.text == "const")
                    {
                        return Err(source.error(
                            nested.start,
                            "unexpected const in initializer, expected ';'",
                        ));
                    }
                    constants.push(Constant {
                        start: token.start,
                        expression,
                    });
                }
            }
            _ => {}
        }
    }

    if functions.is_empty() {
        return Ok(source);
    }

    let used_names = tokens
        .iter()
        .filter(|token| is_ident(token.text))
        .map(|token| token.text)
        .collect();
    let mut expansion = Expansion {
        source: &source,
        tokens: &tokens,
        functions: &functions,
        used_names,
        next_name: 0,
        calls: 0,
        generated_bytes: 0,
    };

    for constant in constants {
        let mut evaluation = Evaluation::default();
        let value = expansion.lower(constant.expression.clone(), &[], 0, &mut evaluation)?;
        if evaluation.declarations.is_empty() {
            continue;
        }
        edits.push(Edit {
            range: constant.start..constant.start,
            text: evaluation.declarations,
        });
        edits.push(Edit {
            range: byte_range(&tokens, constant.expression),
            text: value,
        });
    }

    edits.sort_by_key(|edit| edit.range.start);
    Ok(source.edit(edits))
}

fn token_text<'a>(tokens: &[Token<'a>], index: usize) -> Option<&'a str> {
    tokens.get(index).map(|token| token.text)
}

fn expect(
    source: &Source,
    tokens: &[Token<'_>],
    index: &mut usize,
    text: &str,
) -> Result<(), ShaderError> {
    if token_text(tokens, *index) != Some(text) {
        return Err(source.error(
            offset(source, tokens, *index),
            format!("expected '{text}' in const fn"),
        ));
    }
    *index += 1;
    Ok(())
}

fn offset(source: &Source, tokens: &[Token<'_>], index: usize) -> usize {
    tokens
        .get(index)
        .map_or(source.text.len(), |token| token.start)
}

fn parse_name<'a>(
    source: &Source,
    tokens: &[Token<'a>],
    index: &mut usize,
) -> Result<&'a str, ShaderError> {
    let Some(name) = token_text(tokens, *index).filter(|text| is_ident(text)) else {
        return Err(source.error(
            offset(source, tokens, *index),
            "expected a name in const fn",
        ));
    };
    *index += 1;
    Ok(name)
}

fn parse_scalar<'a>(
    source: &Source,
    tokens: &[Token<'a>],
    index: &mut usize,
) -> Result<&'a str, ShaderError> {
    let Some(kind @ ("bool" | "i32" | "u32" | "f32")) = token_text(tokens, *index) else {
        return Err(source.error(
            offset(source, tokens, *index),
            "const fn types must be bool, i32, u32, or f32",
        ));
    };
    *index += 1;
    Ok(kind)
}

fn parse_function<'a>(
    source: &Source,
    tokens: &[Token<'a>],
    mut index: usize,
) -> Result<(&'a str, ConstFunction<'a>), ShaderError> {
    let name = parse_name(source, tokens, &mut index)?;
    expect(source, tokens, &mut index, "(")?;
    let mut parameters: Vec<Parameter<'a>> = Vec::new();
    while token_text(tokens, index) != Some(")") {
        let parameter_start = offset(source, tokens, index);
        let parameter = parse_name(source, tokens, &mut index)?;
        expect(source, tokens, &mut index, ":")?;
        let kind = parse_scalar(source, tokens, &mut index)?;
        if parameters.iter().any(|existing| existing.name == parameter) {
            return Err(source.error(
                parameter_start,
                format!("duplicate const fn parameter '{parameter}'"),
            ));
        }
        parameters.push(Parameter {
            name: parameter,
            kind,
        });
        if token_text(tokens, index) == Some(")") {
            break;
        }
        expect(source, tokens, &mut index, ",")?;
    }
    expect(source, tokens, &mut index, ")")?;
    expect(source, tokens, &mut index, "->")?;
    let result = parse_scalar(source, tokens, &mut index)?;
    expect(source, tokens, &mut index, "{")?;
    expect(source, tokens, &mut index, "return")?;

    let start = index;
    while let Some(token) = tokens.get(index) {
        if matches!(token.text, ";" | "{" | "}") {
            break;
        }
        index += 1;
    }
    if start == index {
        return Err(source.error(
            offset(source, tokens, index),
            "const fn requires one returned expression",
        ));
    }
    let expression = start..index;
    expect(source, tokens, &mut index, ";")?;
    expect(source, tokens, &mut index, "}")?;
    Ok((
        name,
        ConstFunction {
            parameters,
            result,
            expression,
        },
    ))
}

fn constant_expression(tokens: &[Token<'_>], index: usize) -> Option<Range<usize>> {
    let mut start = None;
    for (index, token) in tokens.iter().enumerate().skip(index) {
        match token.text {
            "=" if start.is_none() => start = Some(index + 1),
            ";" => {
                return start
                    .filter(|&start| start < index)
                    .map(|start| start..index);
            }
            "{" | "}" => return None,
            _ => {}
        }
    }
    None
}

fn byte_range(tokens: &[Token<'_>], range: Range<usize>) -> Range<usize> {
    tokens[range.start].start..tokens[range.end - 1].end
}

fn is_template_head(text: &str) -> bool {
    matches!(
        text,
        "array"
            | "atomic"
            | "ptr"
            | "bitcast"
            | "binding_array"
            | "vec2"
            | "vec3"
            | "vec4"
            | "mat2x2"
            | "mat2x3"
            | "mat2x4"
            | "mat3x2"
            | "mat3x3"
            | "mat3x4"
            | "mat4x2"
            | "mat4x3"
            | "mat4x4"
    ) || text.starts_with("texture_")
}

fn call_arguments(
    source: &Source,
    tokens: &[Token<'_>],
    arguments_start: usize,
    end: usize,
) -> Result<(Vec<Range<usize>>, usize), ShaderError> {
    let mut arguments = Vec::new();
    let mut groups = Vec::new();
    let mut start = arguments_start;
    for index in arguments_start..end {
        let token = &tokens[index];
        match token.text {
            "(" => groups.push(")"),
            "[" => groups.push("]"),
            "<" if is_template_head(tokens[index - 1].text) => groups.push(">"),
            ">" if groups.last() == Some(&">") => {
                groups.pop();
            }
            ")" if groups.is_empty() => {
                if start != index {
                    arguments.push(start..index);
                }
                return Ok((arguments, index));
            }
            ")" | "]" => {
                if groups.pop() != Some(token.text) {
                    break;
                }
            }
            "," if groups.is_empty() => {
                if index == start {
                    return Err(source.error(token.start, "expected a const fn argument"));
                }
                arguments.push(start..index);
                start = index + 1;
            }
            _ => {}
        }
    }
    Err(source.error(
        tokens[arguments_start - 1].start,
        "const fn argument list has unclosed delimiters",
    ))
}

struct Expansion<'a> {
    source: &'a Source,
    tokens: &'a [Token<'a>],
    functions: &'a BTreeMap<&'a str, ConstFunction<'a>>,
    used_names: BTreeSet<&'a str>,
    next_name: usize,
    calls: usize,
    generated_bytes: usize,
}

#[derive(Default)]
struct Evaluation<'a> {
    active: Vec<&'a str>,
    declarations: String,
}

impl<'a> Expansion<'a> {
    fn lower(
        &mut self,
        expression: Range<usize>,
        parameters: &[(&str, String)],
        depth: usize,
        evaluation: &mut Evaluation<'a>,
    ) -> Result<String, ShaderError> {
        let tokens = self.tokens;
        let functions = self.functions;
        let range = byte_range(tokens, expression.clone());
        if depth > MAX_CALL_DEPTH {
            return Err(self
                .source
                .error(range.start, "const fn specialization depth exceeded"));
        }
        let mut output = String::new();
        let mut cursor = range.start;
        let mut index = expression.start;
        while index < expression.end {
            let token = &tokens[index];
            if index > expression.start && tokens[index - 1].text == "." {
                index += 1;
                continue;
            }
            if let Some((_, value)) = parameters.iter().find(|(name, _)| *name == token.text) {
                output.push_str(&self.source.text[cursor..token.start]);
                output.push_str(value);
                cursor = token.end;
            } else if token_text(tokens, index + 1) == Some("(")
                && let Some(function) = functions.get(token.text)
            {
                let (arguments, close) =
                    call_arguments(self.source, tokens, index + 2, expression.end)?;
                let value = self
                    .specialize_call(token, function, arguments, parameters, depth, evaluation)?;
                output.push_str(&self.source.text[cursor..token.start]);
                output.push_str(&value);
                cursor = tokens[close].end;
                index = close;
            }
            index += 1;
        }
        output.push_str(&self.source.text[cursor..range.end]);
        Ok(output)
    }

    fn specialize_call(
        &mut self,
        token: &Token<'a>,
        function: &ConstFunction<'a>,
        arguments: Vec<Range<usize>>,
        parameters: &[(&str, String)],
        depth: usize,
        evaluation: &mut Evaluation<'a>,
    ) -> Result<String, ShaderError> {
        if arguments.len() != function.parameters.len() {
            return Err(self.source.error(
                token.start,
                format!(
                    "const fn '{}' expects {} argument{}, found {}",
                    token.text,
                    function.parameters.len(),
                    if function.parameters.len() == 1 {
                        ""
                    } else {
                        "s"
                    },
                    arguments.len(),
                ),
            ));
        }
        if evaluation.active.contains(&token.text) {
            return Err(self
                .source
                .error(token.start, format!("recursive const fn '{}'", token.text)));
        }
        if self.calls == MAX_SPECIALIZATIONS {
            return Err(self
                .source
                .error(token.start, "const fn specialization count exceeded"));
        }
        self.calls += 1;

        let mut values = Vec::with_capacity(arguments.len());
        for (argument, parameter) in arguments.into_iter().zip(&function.parameters) {
            let value = self.lower(argument, parameters, depth + 1, evaluation)?;
            let name = self.typed_const(
                token.start,
                &mut evaluation.declarations,
                parameter.kind,
                &value,
            )?;
            values.push((parameter.name, name));
        }

        // Recursion is a body dependency. A nested actual argument such as
        // twice(twice(2)) can be evaluated before revisiting the body.
        evaluation.active.push(token.text);
        let body = self.lower(function.expression.clone(), &values, depth + 1, evaluation);
        evaluation.active.pop();
        self.typed_const(
            token.start,
            &mut evaluation.declarations,
            function.result,
            &body?,
        )
    }

    fn typed_const(
        &mut self,
        offset: usize,
        output: &mut String,
        kind: &str,
        value: &str,
    ) -> Result<String, ShaderError> {
        let name = loop {
            let name = format!("_huesl_const_{}", self.next_name);
            self.next_name += 1;
            if !self.used_names.contains(name.as_str()) {
                break name;
            }
        };
        let old_len = output.len();
        writeln!(output, "const {name}: {kind} = {value};").expect("writing to a string");
        self.generated_bytes += output.len() - old_len;
        if self.generated_bytes > MAX_GENERATED_BYTES {
            return Err(self
                .source
                .error(offset, "const fn generated source limit exceeded"));
        }
        Ok(name)
    }
}
