use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{self, Delimiter, MacroDecl, TokenKind as K, TokenTree as Tree},
};

const MAX_DEFINITION_TREES: usize = 1024;
const MAX_MATCH_WORK: usize = 24_000;
const MAX_ARGUMENT_TREES: usize = 512;
const MAX_FRONTIER: usize = 256;
const MAX_OUTPUT_TREES: usize = 4096;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub(crate) struct Origin {
    pub start: usize,
    pub end: usize,
    pub source: Span,
    pub from_definition: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub(crate) struct Expansion {
    pub text: String,
    pub origins: Vec<Origin>,
}

#[derive(Clone)]
pub(crate) struct CompiledMacro {
    name: String,
    span: Span,
    arms: Vec<CompiledArm>,
}

#[derive(Clone)]
struct CompiledArm {
    span: Span,
    pattern: Vec<Pattern>,
    template: Vec<Template>,
    repeated_captures: Vec<bool>,
}

#[derive(Clone)]
enum Pattern {
    Literal(Tree),
    Group(Delimiter, Vec<Pattern>),
    Capture(usize, CaptureKind),
    Repeat {
        body: Vec<Pattern>,
        separator: Option<Tree>,
        minimum: usize,
    },
}

#[derive(Clone, Copy)]
enum CaptureKind {
    Expression,
    Type,
    Ident,
    Tree,
}

#[derive(Clone)]
enum Template {
    Literal(Tree),
    Group(Delimiter, Vec<Template>, Span),
    Capture(usize, CaptureKind, Span),
    Repeat {
        body: Vec<Template>,
        captures: Vec<usize>,
        separator: Option<Tree>,
        minimum: usize,
        span: Span,
    },
}

struct Definition {
    ids: BTreeMap<String, usize>,
    repeated: Vec<bool>,
    kinds: Vec<CaptureKind>,
}

#[derive(Clone, Default)]
struct Capture<'a> {
    // A scalar capture uses slot zero. A repeated capture has one slot per
    // repetition and has no slots when a zero-length repetition matches.
    slots: Vec<&'a [Tree]>,
}

#[derive(Clone)]
struct Match<'a> {
    position: usize,
    captures: Vec<Capture<'a>>,
}

pub(crate) fn compile(
    declaration: &MacroDecl,
    span: Span,
) -> Result<CompiledMacro, Vec<Diagnostic>> {
    let mut arms = Vec::new();
    let mut errors = Vec::new();
    if declaration.arms.is_empty() {
        errors.push(*definition_error(
            span,
            "A pattern macro needs at least one arm",
        ));
    }
    let count = declaration
        .arms
        .iter()
        .map(|arm| tree_count(&arm.pattern).saturating_add(tree_count(&arm.template)))
        .fold(0usize, usize::saturating_add);
    if count > MAX_DEFINITION_TREES {
        return Err(vec![*definition_error(
            span,
            format!("A macro definition is limited to {MAX_DEFINITION_TREES} token trees"),
        )]);
    }
    let spelling = declaration
        .arms
        .iter()
        .map(|arm| spelling_size(&arm.pattern).saturating_add(spelling_size(&arm.template)))
        .fold(0usize, usize::saturating_add);
    if spelling > MAX_OUTPUT_BYTES {
        return Err(vec![*definition_error(
            span,
            "Macro definition exceeds its token spelling size limit",
        )]);
    }
    for arm in &declaration.arms {
        let mut definition = Definition {
            ids: BTreeMap::new(),
            repeated: Vec::new(),
            kinds: Vec::new(),
        };
        let compiled: Result<_, Box<Diagnostic>> = (|| {
            let pattern = pattern(&arm.pattern, &mut definition, false)?;
            let template = template(&arm.template, &definition, false, &mut Vec::new())?;
            Ok(CompiledArm {
                span: arm.span,
                pattern,
                template,
                repeated_captures: definition.repeated,
            })
        })();
        match compiled {
            Ok(arm) => arms.push(arm),
            Err(error) => errors.push(*error),
        }
    }
    if errors.is_empty() {
        Ok(CompiledMacro {
            name: declaration.name.clone(),
            span,
            arms,
        })
    } else {
        Err(errors)
    }
}

pub(crate) fn expand_compiled(
    declaration: &CompiledMacro,
    args: &[Tree],
    invocation: Span,
    definition_prefix: &[String],
) -> Result<Expansion, Box<Diagnostic>> {
    if spelling_size(args) > MAX_OUTPUT_BYTES {
        return Err(invocation_error(
            "HUE-X004",
            "Macro invocation exceeds its argument spelling size limit",
            invocation,
            declaration,
        ));
    }
    if tree_count(args) > MAX_ARGUMENT_TREES {
        return Err(invocation_error(
            "HUE-X004",
            format!("Macro invocation exceeds {MAX_ARGUMENT_TREES} argument token trees"),
            invocation,
            declaration,
        ));
    }
    let mut matcher = Matcher {
        remaining: MAX_MATCH_WORK,
    };
    let mut selected: Option<(&CompiledArm, Match<'_>)> = None;
    for arm in &declaration.arms {
        let initial = Match {
            position: 0,
            captures: vec![Capture::default(); arm.repeated_captures.len()],
        };
        let matches = matcher
            .sequence(&arm.pattern, args, initial)
            .map_err(|()| {
                invocation_error(
                    "HUE-X004",
                    "Macro matching exceeded its work budget",
                    invocation,
                    declaration,
                )
            })?;
        for candidate in matches
            .into_iter()
            .filter(|candidate| candidate.position == args.len())
        {
            if let Some((previous, _)) = selected {
                let mut error = invocation_error(
                    "HUE-X003",
                    format!("Ambiguous invocation of macro '{}'", declaration.name),
                    invocation,
                    declaration,
                );
                if previous.span == arm.span {
                    error.related.push(Related {
                        span: arm.span,
                        message: "This arm has more than one complete match".into(),
                    });
                } else {
                    error.related.push(Related {
                        span: previous.span,
                        message: "First matching arm".into(),
                    });
                    error.related.push(Related {
                        span: arm.span,
                        message: "Another matching arm".into(),
                    });
                }
                error
                    .help
                    .push("Make the patterns distinct with a literal token or a separator.".into());
                return Err(error);
            }
            selected = Some((arm, candidate));
        }
    }
    let Some((arm, selected)) = selected else {
        let mut error = invocation_error(
            "HUE-X002",
            format!(
                "No arm of macro '{}' matches the invocation",
                declaration.name
            ),
            invocation,
            declaration,
        );
        error
            .related
            .extend(declaration.arms.iter().take(8).map(|arm| Related {
                span: arm.span,
                message: "Candidate arm".into(),
            }));
        error.help.push(
            "Match an arm's token pattern and provide valid syntax for its typed captures.".into(),
        );
        return Err(error);
    };
    let mut emitter = Emitter {
        remaining: MAX_OUTPUT_TREES,
        captures: &selected.captures,
        repeated_captures: &arm.repeated_captures,
    };
    let emitted = emitter.sequence(&arm.template, None).map_err(|issue| {
        let mut error = invocation_error("HUE-X004", issue.message, invocation, declaration);
        if let Some(span) = issue.span {
            error.related.push(Related {
                span,
                message: "Expansion failed in this template".into(),
            });
        }
        error
    })?;
    let mut output = Output {
        result: Expansion {
            text: String::new(),
            origins: Vec::new(),
        },
        definition_prefix,
        max_bytes: MAX_OUTPUT_BYTES,
        locals: Vec::new(),
        used_names: { let mut names = BTreeSet::new(); collect_emitted_names(&emitted, &mut names); names },
        nonce: (invocation.file, invocation.start),
        fresh_index: 0,
    };
    output.sequence(&emitted).map_err(|issue| {
        let mut error = invocation_error("HUE-X004", issue.message, invocation, declaration);
        if let Some(span) = issue.span {
            error.related.push(Related {
                span,
                message: "Expansion failed here".into(),
            });
        }
        error
    })?;
    Ok(output.result)
}

/// Render a caller-owned list losslessly at token boundaries for parsing staged
/// ordinary call arguments. Origin spans are recovered by the caller.
fn render_arguments(trees: &[Tree]) -> Expansion {
    let mut output = Output {
        result: Expansion {
            text: String::new(),
            origins: Vec::new(),
        },
        definition_prefix: &[],
        max_bytes: usize::MAX,
        locals: Vec::new(),
        used_names: BTreeSet::new(),
        nonce: (0, 0),
        fresh_index: 0,
    };
    for tree in trees {
        output
            .captured(tree)
            .expect("argument emission cannot exhaust its budget");
    }
    output.result
}

fn definition_error(span: Span, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error("HUE-X001", message, span))
}

fn invocation_error(
    code: &str,
    message: impl Into<String>,
    invocation: Span,
    declaration: &CompiledMacro,
) -> Box<Diagnostic> {
    let mut error = Diagnostic::error(code, message, invocation);
    error.related.push(Related {
        span: declaration.span,
        message: "Macro declared here".into(),
    });
    Box::new(error)
}

fn span(tree: &Tree) -> Span {
    match tree {
        Tree::Token { span, .. } | Tree::Group { span, .. } => *span,
    }
}

fn kind(tree: &Tree) -> Option<K> {
    match tree {
        Tree::Token { kind, .. } => Some(*kind),
        Tree::Group { .. } => None,
    }
}

fn ident(tree: &Tree) -> Option<&str> {
    match tree {
        Tree::Token {
            kind: K::Ident,
            text,
            ..
        } => Some(text),
        _ => None,
    }
}

fn repetition_suffix(
    trees: &[Tree],
    start: usize,
    site: Span,
) -> Result<(Option<Tree>, usize, usize), Box<Diagnostic>> {
    for offset in 0..=1 {
        let Some(tree) = trees.get(start + offset) else {
            break;
        };
        let minimum = match kind(tree) {
            Some(K::Star) => 0,
            Some(K::Plus) => 1,
            _ => continue,
        };
        let separator = if offset == 0 {
            None
        } else {
            Some(trees[start].clone())
        };
        if separator
            .as_ref()
            .is_some_and(|tree| matches!(kind(tree), None | Some(K::Dollar)))
        {
            break;
        }
        return Ok((separator, minimum, start + offset + 1));
    }
    Err(definition_error(
        site,
        "A repetition needs '*' or '+' after its optional separator",
    ))
}

fn pattern(
    trees: &[Tree],
    definition: &mut Definition,
    repeated: bool,
) -> Result<Vec<Pattern>, Box<Diagnostic>> {
    let mut result = Vec::new();
    let mut index = 0;
    while let Some(tree) = trees.get(index) {
        index += 1;
        if kind(tree) == Some(K::Dollar) {
            let site = span(tree);
            let next = trees.get(index).ok_or_else(|| {
                definition_error(site, "Expected a capture or repetition after '$'")
            })?;
            if let Tree::Group {
                delimiter: Delimiter::Parenthesis,
                children,
                ..
            } = next
            {
                if repeated {
                    return Err(definition_error(
                        site,
                        "Nested repetitions are not supported",
                    ));
                }
                let (separator, minimum, end) = repetition_suffix(trees, index + 1, site)?;
                let body = pattern(children, definition, true)?;
                if body.is_empty() {
                    return Err(definition_error(
                        site,
                        "A repetition must consume at least one token tree",
                    ));
                }
                result.push(Pattern::Repeat {
                    body,
                    separator,
                    minimum,
                });
                index = end;
                continue;
            }
            let name = ident(next)
                .ok_or_else(|| definition_error(span(next), "Expected a capture name after '$'"))?;
            if trees.get(index + 1).and_then(kind) != Some(K::Colon) {
                return Err(definition_error(
                    span(next),
                    "Use '$name: expr', '$name: type', '$name: ident', or '$name: tt'",
                ));
            }
            let fragment = trees
                .get(index + 2)
                .ok_or_else(|| definition_error(site, "Missing capture fragment kind"))?;
            let fragment = match ident(fragment) {
                Some("expr") => CaptureKind::Expression,
                Some("type") => CaptureKind::Type,
                Some("ident") => CaptureKind::Ident,
                Some("tt") => CaptureKind::Tree,
                _ => {
                    return Err(definition_error(
                        span(fragment),
                        "Unknown capture kind; expected expr, type, ident, or tt",
                    ));
                }
            };
            let id = definition.repeated.len();
            if definition.ids.insert(name.into(), id).is_some() {
                return Err(definition_error(
                    site,
                    format!("Capture '${name}' is already bound in this arm"),
                ));
            }
            definition.repeated.push(repeated);
            definition.kinds.push(fragment);
            result.push(Pattern::Capture(id, fragment));
            index += 3;
        } else if let Tree::Group {
            delimiter,
            children,
            ..
        } = tree
        {
            result.push(Pattern::Group(
                *delimiter,
                pattern(children, definition, repeated)?,
            ));
        } else {
            result.push(Pattern::Literal(tree.clone()));
        }
    }
    Ok(result)
}

fn template(
    trees: &[Tree],
    definition: &Definition,
    repeated: bool,
    used: &mut Vec<usize>,
) -> Result<Vec<Template>, Box<Diagnostic>> {
    let mut result = Vec::new();
    let mut index = 0;
    while let Some(tree) = trees.get(index) {
        index += 1;
        if kind(tree) == Some(K::Dollar) {
            let site = span(tree);
            let next = trees.get(index).ok_or_else(|| {
                definition_error(site, "Expected a capture or repetition after '$'")
            })?;
            if let Tree::Group {
                delimiter: Delimiter::Parenthesis,
                children,
                ..
            } = next
            {
                if repeated {
                    return Err(definition_error(
                        site,
                        "Nested template repetitions are not supported",
                    ));
                }
                let (separator, minimum, end) = repetition_suffix(trees, index + 1, site)?;
                if let Some(separator) = &separator {
                    validate_template_token(separator)?;
                }
                let mut captures = Vec::new();
                let body = template(children, definition, true, &mut captures)?;
                captures.sort_unstable();
                captures.dedup();
                if captures.is_empty() {
                    return Err(definition_error(
                        site,
                        "A template repetition needs a repeated capture to determine its length",
                    ));
                }
                result.push(Template::Repeat {
                    body,
                    captures,
                    separator,
                    minimum,
                    span: site,
                });
                index = end;
                continue;
            }
            let name = ident(next)
                .ok_or_else(|| definition_error(span(next), "Expected a capture name after '$'"))?;
            let id = definition.ids.get(name).copied().ok_or_else(|| {
                definition_error(
                    span(next),
                    format!("Template uses unknown capture '${name}'"),
                )
            })?;
            if definition.repeated[id] {
                if !repeated {
                    return Err(definition_error(
                        span(next),
                        format!(
                            "Repeated capture '${name}' must appear inside a template repetition"
                        ),
                    ));
                }
                used.push(id);
            }
            result.push(Template::Capture(id, definition.kinds[id], site));
            index += 1;
        } else if let Tree::Group {
            delimiter,
            children,
            span,
        } = tree
        {
            result.push(Template::Group(
                *delimiter,
                template(children, definition, repeated, used)?,
                *span,
            ));
        } else {
            validate_template_token(tree)?;
            result.push(Template::Literal(tree.clone()));
        }
    }
    Ok(result)
}

fn validate_template_token(tree: &Tree) -> Result<(), Box<Diagnostic>> {
    if matches!(
        kind(tree),
        Some(
            K::Match
                | K::For
                | K::Fn
                | K::Use
                | K::Trait
                | K::Impl
                | K::Macro
                | K::Struct
                | K::Quote
        )
    ) {
        return Err(definition_error(
            span(tree),
            "Definition-written binders and declarations need hygienic generation support; substitute caller syntax instead",
        ));
    }
    Ok(())
}

struct Matcher {
    remaining: usize,
}

impl Matcher {
    fn charge(&mut self, units: usize) -> Result<(), ()> {
        self.remaining = self.remaining.checked_sub(units).ok_or(())?;
        Ok(())
    }

    fn sequence<'a>(
        &mut self,
        patterns: &[Pattern],
        args: &'a [Tree],
        first: Match<'a>,
    ) -> Result<Vec<Match<'a>>, ()> {
        let mut frontier = vec![first];
        for pattern in patterns {
            let mut next = Vec::new();
            for state in frontier {
                self.step(pattern, args, state, &mut next)?;
                if next.len() > MAX_FRONTIER {
                    return Err(());
                }
            }
            if next.is_empty() {
                return Ok(next);
            }
            frontier = next;
        }
        Ok(frontier)
    }

    fn step<'a>(
        &mut self,
        pattern: &Pattern,
        args: &'a [Tree],
        mut state: Match<'a>,
        output: &mut Vec<Match<'a>>,
    ) -> Result<(), ()> {
        self.charge(1)?;
        match pattern {
            Pattern::Literal(expected) => {
                if args
                    .get(state.position)
                    .is_some_and(|actual| equal_tree(expected, actual))
                {
                    state.position += 1;
                    output.push(state);
                }
            }
            Pattern::Group(delimiter, child_patterns) => {
                if let Some(Tree::Group {
                    delimiter: d,
                    children,
                    ..
                }) = args.get(state.position)
                    && delimiter == d
                {
                    let end = state.position + 1;
                    state.position = 0;
                    let matched = self.sequence(child_patterns, children, state)?;
                    output.extend(matched.into_iter().filter_map(|mut item| {
                        if item.position != children.len() {
                            return None;
                        }
                        item.position = end;
                        Some(item)
                    }));
                }
            }
            Pattern::Capture(id, capture) => {
                let start = state.position;
                match capture {
                    CaptureKind::Tree | CaptureKind::Ident => {
                        if let Some(tree) = args.get(start)
                            && (matches!(capture, CaptureKind::Tree) || ident(tree).is_some())
                        {
                            state.captures[*id].slots.push(&args[start..start + 1]);
                            state.position += 1;
                            output.push(state);
                        }
                    }
                    CaptureKind::Expression | CaptureKind::Type => {
                        // Only the grammar decides if a prefix is valid.
                        // Top-level separators outside type angle brackets
                        // prevent common variadic calls from guessing long
                        // fragments across the rest of their argument list.
                        let limit = fragment_limit(args, start, *capture);
                        for end in start + 1..=limit {
                            let fragment = &args[start..end];
                            self.charge(tree_count(fragment))?;
                            let text = render_arguments(fragment).text;
                            if text.len() > MAX_OUTPUT_BYTES {
                                return Err(());
                            }
                            let valid = match capture {
                                CaptureKind::Expression => {
                                    let (expr, errors) = syntax::parse_expression(0, &text);
                                    expr.is_some() && errors.is_empty()
                                }
                                CaptureKind::Type => {
                                    let (ty, errors) = syntax::parse_type(0, &text);
                                    ty.is_some() && errors.is_empty()
                                }
                                _ => unreachable!(),
                            };
                            if valid {
                                let mut matched = state.clone();
                                matched.captures[*id].slots.push(fragment);
                                matched.position = end;
                                output.push(matched);
                            }
                        }
                    }
                }
            }
            Pattern::Repeat {
                body,
                separator,
                minimum,
            } => {
                let mut frontier = vec![state];
                if *minimum == 0 {
                    output.extend(frontier.iter().cloned());
                }
                let mut count = 0;
                while !frontier.is_empty() {
                    let mut next = Vec::new();
                    for mut partial in frontier {
                        if count > 0
                            && let Some(separator) = separator
                        {
                            if !args
                                .get(partial.position)
                                .is_some_and(|actual| equal_tree(separator, actual))
                            {
                                continue;
                            }
                            partial.position += 1;
                        }
                        next.extend(self.sequence(body, args, partial)?);
                        if next.len() > MAX_FRONTIER {
                            return Err(());
                        }
                    }
                    count += 1;
                    if count >= *minimum {
                        output.extend(next.iter().cloned());
                        if output.len() > MAX_FRONTIER {
                            return Err(());
                        }
                    }
                    frontier = next;
                }
            }
        }
        Ok(())
    }
}

fn fragment_limit(trees: &[Tree], start: usize, capture: CaptureKind) -> usize {
    let mut angle_depth = 0usize;
    for (offset, tree) in trees[start..].iter().enumerate() {
        match kind(tree) {
            Some(K::Lt) if matches!(capture, CaptureKind::Type) => angle_depth += 1,
            Some(K::Gt) if angle_depth != 0 => angle_depth -= 1,
            Some(K::FatArrow) if matches!(capture, CaptureKind::Expression) && offset > 0
                && matches!(&trees[start + offset - 1], Tree::Group { delimiter: Delimiter::Parenthesis, .. }) => {
                // A parenthesized parameter list may begin an arrow closure.
                // Preserve the shorter prefix as a possible match, and let
                // the expression parser validate the complete callback.
            }
            Some(K::Comma | K::Semi | K::FatArrow) if angle_depth == 0 => return start + offset,
            _ => {}
        }
    }
    trees.len()
}

fn spelling_size(trees: &[Tree]) -> usize {
    trees
        .iter()
        .map(|tree| match tree {
            Tree::Token { text, .. } => text.len(),
            Tree::Group { children, .. } => 2usize.saturating_add(spelling_size(children)),
        })
        .fold(0, usize::saturating_add)
}

fn tree_count(trees: &[Tree]) -> usize {
    trees
        .iter()
        .map(|tree| match tree {
            Tree::Token { .. } => 1,
            Tree::Group { children, .. } => 1usize.saturating_add(tree_count(children)),
        })
        .fold(0, usize::saturating_add)
}

fn equal_tree(left: &Tree, right: &Tree) -> bool {
    match (left, right) {
        (
            Tree::Token {
                kind: a, text: x, ..
            },
            Tree::Token {
                kind: b, text: y, ..
            },
        ) => a == b && x == y,
        (
            Tree::Group {
                delimiter: a,
                children: x,
                ..
            },
            Tree::Group {
                delimiter: b,
                children: y,
                ..
            },
        ) => a == b && x.len() == y.len() && x.iter().zip(y).all(|(x, y)| equal_tree(x, y)),
        _ => false,
    }
}

enum Emitted<'a> {
    Definition(&'a Tree),
    Captured(&'a Tree),
    Group(Delimiter, Vec<Emitted<'a>>, Span),
}

#[derive(Debug)]
struct EmitIssue {
    message: &'static str,
    span: Option<Span>,
}

struct Emitter<'a> {
    remaining: usize,
    captures: &'a [Capture<'a>],
    repeated_captures: &'a [bool],
}

impl<'a> Emitter<'a> {
    fn charge(&mut self, count: usize) -> Result<(), EmitIssue> {
        self.remaining = self.remaining.checked_sub(count).ok_or(EmitIssue {
            message: "Expanded macro exceeds its token-tree output budget",
            span: None,
        })?;
        Ok(())
    }

    fn sequence(
        &mut self,
        template: &'a [Template],
        iteration: Option<usize>,
    ) -> Result<Vec<Emitted<'a>>, EmitIssue> {
        let mut output = Vec::new();
        for node in template {
            match node {
                Template::Literal(tree) => {
                    self.charge(1)?;
                    output.push(Emitted::Definition(tree));
                }
                Template::Group(delimiter, body, span) => {
                    self.charge(1)?;
                    output.push(Emitted::Group(
                        *delimiter,
                        self.sequence(body, iteration)?,
                        *span,
                    ));
                }
                Template::Capture(id, capture_kind, span) => {
                    let index = if self.repeated_captures[*id] {
                        iteration.expect("repeated template capture follows validation")
                    } else {
                        0
                    };
                    let trees = self.captures[*id].slots.get(index).ok_or(EmitIssue {
                        message: "Template repetition capture is unavailable in this iteration",
                        span: Some(*span),
                    })?;
                    self.charge(tree_count(trees))?;
                    if matches!(capture_kind, CaptureKind::Expression) {
                        self.charge(1)?;
                        output.push(Emitted::Group(
                            Delimiter::Parenthesis,
                            trees.iter().map(Emitted::Captured).collect(),
                            *span,
                        ));
                    } else {
                        output.extend(trees.iter().map(Emitted::Captured));
                    }
                }
                Template::Repeat {
                    body,
                    captures,
                    separator,
                    minimum,
                    span,
                } => {
                    let length = self.captures[captures[0]].slots.len();
                    if length < *minimum
                        || captures
                            .iter()
                            .any(|id| self.captures[*id].slots.len() != length)
                    {
                        return Err(EmitIssue {
                            message: "Template repetition captures have incompatible lengths",
                            span: Some(*span),
                        });
                    }
                    for item in 0..length {
                        if item > 0
                            && let Some(separator) = separator
                        {
                            self.charge(1)?;
                            output.push(Emitted::Definition(separator));
                        }
                        output.extend(self.sequence(body, Some(item))?);
                    }
                }
            }
        }
        Ok(output)
    }
}

fn collect_emitted_names(items: &[Emitted<'_>], names: &mut BTreeSet<String>) {
    fn tree_names(tree: &Tree, names: &mut BTreeSet<String>) {
        if let Some(name) = ident(tree) { names.insert(name.to_owned()); }
        if let Tree::Group { children, .. } = tree {
            for child in children { tree_names(child, names); }
        }
    }
    for item in items {
        match item {
            Emitted::Definition(tree) | Emitted::Captured(tree) => tree_names(tree, names),
            Emitted::Group(_, items, _) => collect_emitted_names(items, names),
        }
    }
}

struct Output<'a> {
    result: Expansion,
    definition_prefix: &'a [String],
    max_bytes: usize,
    locals: Vec<BTreeMap<String, String>>,
    used_names: BTreeSet<String>,
    nonce: (usize, usize),
    fresh_index: usize,
}

impl Output<'_> {
    fn fresh_local(&mut self) -> String {
        loop {
            let name = format!("__hue_macro_local_{}_{}_{}", self.nonce.0, self.nonce.1, self.fresh_index);
            self.fresh_index += 1;
            if self.used_names.insert(name.clone()) { return name; }
        }
    }

    fn sequence(&mut self, emitted: &[Emitted<'_>]) -> Result<(), EmitIssue> {
        let mut index = 0;
        let mut pending: Option<(String, String, Span)> = None;
        while let Some(item) = emitted.get(index) {
            match item {
                Emitted::Captured(tree) => self.captured(tree)?,
                Emitted::Group(delimiter, items, origin) => {
                    let (open, close) = delimiter_tokens(*delimiter);
                    self.token(open, opening(*origin), true)?;
                    if *delimiter == Delimiter::Brace { self.locals.push(BTreeMap::new()); }
                    self.sequence(items)?;
                    if *delimiter == Delimiter::Brace { self.locals.pop(); }
                    self.token(close, closing(*origin), true)?;
                }
                Emitted::Definition(tree) => {
                    let Tree::Token {
                        kind: current,
                        text,
                        span,
                    } = tree
                    else {
                        unreachable!("literal templates store groups separately")
                    };
                    if *current == K::Let {
                        if self.locals.is_empty() || pending.is_some() {
                            return Err(EmitIssue { message: "Definition-written let needs its own braced lexical block and initializer", span: Some(*span) });
                        }
                        self.token(text, *span, true)?;
                        let mut binder = index + 1;
                        if let Some(Emitted::Definition(Tree::Token { kind: K::Mut, text, span })) = emitted.get(binder) {
                            self.token(text, *span, true)?;
                            binder += 1;
                        }
                        let Some(Emitted::Definition(Tree::Token { kind: K::Ident, text: name, span: name_span })) = emitted.get(binder) else {
                            return Err(EmitIssue { message: "Generated let requires one definition-written local identifier", span: Some(*span) });
                        };
                        // A typed local is hygienically bound just like an
                        // inferred one. Require a definition-written initializer
                        // before the terminating semicolon; type groups and
                        // captured type syntax are processed normally.
                        let initializer=match emitted.get(binder+1) {
                            Some(Emitted::Definition(tree)) if kind(tree)==Some(K::Eq)=>true,
                            Some(Emitted::Definition(tree)) if kind(tree)==Some(K::Colon)=>emitted.iter().skip(binder+2)
                                .take_while(|item| !matches!(item,Emitted::Definition(tree) if kind(tree)==Some(K::Semi)))
                                .any(|item|matches!(item,Emitted::Definition(tree) if kind(tree)==Some(K::Eq))),
                            _=>false,
                        };
                        if matches!(name.as_str(), "self" | "super" | "pkg" | "std" | "dep" | "Self") || !initializer {
                            return Err(EmitIssue { message: "Generated let needs a simple local name and initializer", span: Some(*name_span) });
                        }
                        let fresh = self.fresh_local();
                        self.token(&fresh, *name_span, true)?;
                        pending = Some((name.clone(), fresh, *name_span));
                        index = binder + 1;
                        continue;
                    }
                    if *current == K::Semi {
                        self.token(text, *span, true)?;
                        if let Some((name, fresh, _)) = pending.take() {
                            self.locals.last_mut().expect("generated let has a lexical scope").insert(name, fresh);
                        }
                        index += 1;
                        continue;
                    }
                    let previous = index
                        .checked_sub(1)
                        .and_then(|i| emitted.get(i))
                        .and_then(emitted_kind);
                    let follows_path = matches!(previous, Some(K::Dot | K::PathSep));
                    let next = emitted.get(index + 1).and_then(emitted_kind);
                    let leads_path = next == Some(K::PathSep);
                    let field_label = next == Some(K::Colon);
                    // A parser-reserved unqualified layout-query head is not
                    // a module symbol. Preserve the exact ::< syntax; all
                    // type arguments continue to use normal template hygiene.
                    if *current == K::Ident && !follows_path
                        && leads_path && emitted.get(index + 2).and_then(emitted_kind) == Some(K::Lt)
                        && syntax::is_layout_query_name(text)
                    {
                        self.token(text, *span, true)?;
                        index += 1;
                        continue;
                    }
                    // Preserve exactly the parser's reserved unqualified target-query
                    // calls. Qualified names and ordinary uses remain hygienic.
                    if *current == K::Ident && !follows_path
                        && matches!(text.as_str(), "target_os" | "target_arch" | "target_abi"
                            | "target_feature" | "target_hosted" | "target_shader_backend")
                        && matches!(emitted.get(index + 1),
                            Some(Emitted::Group(Delimiter::Parenthesis, _, _)))
                    {
                        self.token(text, *span, true)?;
                        index += 1;
                        continue;
                    }
                    if *current == K::Ident && !follows_path && !field_label && !leads_path
                        && let Some(local) = self.locals.iter().rev().find_map(|scope| scope.get(text)).cloned()
                    {
                        self.token(&local, *span, true)?;
                        index += 1;
                        continue;
                    }
                    if *current == K::Ident && !follows_path && !field_label {
                        match text.as_str() {
                            "pkg" if leads_path => {
                                self.prefix(1.min(self.definition_prefix.len()), *span, false)?
                            }
                            "std" if leads_path => self.token(text, *span, true)?,
                            // Language builtins are not module-local names.
                            "bool" | "char" | "string" | "str" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "f16" | "f32" | "f64" | "f128" | "bf16" | "f8e5m2" | "f8e4m3fn" | "unorm8" | "unorm16" | "snorm8" | "snorm16" | "Option" | "Result" | "data_stack" | "try_alloc" | "try_copy_slice" | "try_filled_array" | "take_owned" | "replace_owned" => self.token(text,*span,true)?,
                            "self" if leads_path => {
                                self.prefix(self.definition_prefix.len(), *span, false)?
                            }
                            "super" if leads_path => {
                                let mut depth = 1;
                                while emitted.get(index + 2).and_then(definition_ident)
                                    == Some("super")
                                    && emitted.get(index + 3).and_then(emitted_kind)
                                        == Some(K::PathSep)
                                {
                                    index += 2;
                                    depth += 1;
                                }
                                let Some(length) = self
                                    .definition_prefix
                                    .len()
                                    .checked_sub(depth)
                                    .filter(|n| *n != 0)
                                else {
                                    return Err(EmitIssue {
                                        message: "Template path uses 'super' above its definition's module root",
                                        span: Some(*span),
                                    });
                                };
                                self.prefix(length, *span, false)?;
                            }
                            "self" | "super" => {
                                return Err(EmitIssue {
                                    message: "Pass a caller value explicitly; a template cannot capture a caller receiver",
                                    span: Some(*span),
                                });
                            }
                            _ => {
                                self.prefix(self.definition_prefix.len(), *span, true)?;
                                self.token(text, *span, true)?;
                            }
                        }
                    } else {
                        self.token(text, *span, true)?;
                    }
                }
            }
            index += 1;
        }
        if let Some((_,_,span)) = pending { return Err(EmitIssue { message: "Generated let requires a definition-written terminating semicolon", span: Some(span) }); }
        Ok(())
    }

    fn prefix(
        &mut self,
        length: usize,
        span: Span,
        trailing_separator: bool,
    ) -> Result<(), EmitIssue> {
        if length == 0 {
            self.token("pkg", span, true)?;
        } else {
            for index in 0..length {
                if index != 0 {
                    self.token("::", span, true)?;
                }
                self.token(&self.definition_prefix[index], span, true)?;
            }
        }
        if trailing_separator {
            self.token("::", span, true)?;
        }
        Ok(())
    }

    fn captured(&mut self, tree: &Tree) -> Result<(), EmitIssue> {
        match tree {
            Tree::Token { text, span, .. } => self.token(text, *span, false),
            Tree::Group {
                delimiter,
                children,
                span,
            } => {
                let (open, close) = delimiter_tokens(*delimiter);
                self.token(open, opening(*span), false)?;
                for child in children {
                    self.captured(child)?;
                }
                self.token(close, closing(*span), false)
            }
        }
    }

    fn token(&mut self, text: &str, source: Span, from_definition: bool) -> Result<(), EmitIssue> {
        let separator = usize::from(!self.result.text.is_empty());
        if self
            .result
            .text
            .len()
            .saturating_add(separator)
            .saturating_add(text.len())
            > self.max_bytes
        {
            return Err(EmitIssue {
                message: "Expanded macro exceeds its virtual source size limit",
                span: Some(source),
            });
        }
        if separator != 0 {
            self.result.text.push(' ');
        }
        let start = self.result.text.len();
        self.result.text.push_str(text);
        let end = self.result.text.len();
        self.result.origins.push(Origin {
            start,
            end,
            source,
            from_definition,
        });
        Ok(())
    }
}

fn delimiter_tokens(delimiter: Delimiter) -> (&'static str, &'static str) {
    match delimiter {
        Delimiter::Parenthesis => ("(", ")"),
        Delimiter::Bracket => ("[", "]"),
        Delimiter::Brace => ("{", "}"),
    }
}

fn emitted_kind(item: &Emitted<'_>) -> Option<K> {
    match item {
        Emitted::Definition(tree) | Emitted::Captured(tree) => kind(tree),
        Emitted::Group(..) => None,
    }
}

fn definition_ident<'a>(item: &'a Emitted<'_>) -> Option<&'a str> {
    match item {
        Emitted::Definition(tree) => ident(tree),
        _ => None,
    }
}

fn opening(span: Span) -> Span {
    Span::new(
        span.file,
        span.start,
        span.end.min(span.start.saturating_add(1)),
    )
}

fn closing(span: Span) -> Span {
    Span::new(
        span.file,
        span.end.saturating_sub(1).max(span.start),
        span.end,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{ExprKind, ItemKind};

    fn declaration(source: &str) -> (MacroDecl, Span) {
        let (module, diagnostics) = syntax::parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        let item = module.items.into_iter().next().unwrap();
        let ItemKind::Macro(declaration) = item.kind else {
            panic!("expected macro")
        };
        (declaration, item.span)
    }

    fn args(source: &str) -> (Vec<Tree>, Span) {
        let (expression, diagnostics) = syntax::parse_expression(1, source);
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        let expression = expression.unwrap();
        let ExprKind::StageInvoke { args, .. } = expression.kind else {
            panic!("expected invocation")
        };
        (args, expression.span)
    }

    fn expand(decl: &str, invocation: &str) -> Result<Expansion, Box<Diagnostic>> {
        let (declaration, definition) = declaration(decl);
        let (args, invocation) = args(invocation);
        let compiled = compile(&declaration, definition).unwrap();
        expand_compiled(&compiled, &args, invocation, &["pkg".into(), "defs".into()])
    }

    #[test]
    fn expression_captures_remain_grouped_and_use_caller_origins() {
        let expanded = expand(
            "macro product { ($a: expr) => { $a * 2 } }",
            "#product[1 + 2]",
        )
        .unwrap();
        assert_eq!(expanded.text, "( 1 + 2 ) * 2");
        assert_eq!(
            expanded
                .origins
                .iter()
                .filter(|origin| !origin.from_definition)
                .count(),
            3
        );
        assert!(
            expanded
                .origins
                .iter()
                .filter(|origin| !origin.from_definition)
                .all(|origin| origin.source.file == 1)
        );
        let (expression, errors) = syntax::parse_expression(2, &expanded.text);
        assert!(errors.is_empty(), "{errors:?}");
        let ExprKind::Binary(syntax::BinOp::Mul, left, _) = expression.unwrap().kind else {
            panic!("expected product")
        };
        assert!(matches!(
            left.kind,
            ExprKind::Binary(syntax::BinOp::Add, _, _)
        ));
    }

    #[test]
    fn selects_different_shapes_and_matches_nested_token_trees() {
        let source = "macro form { ([$x: type]) => { 1 } (($a: expr, $b: expr)) => { $a + $b } }";
        assert_eq!(expand(source, "#form[[Option<i32>]]").unwrap().text, "1");
        assert_eq!(
            expand(source, "#form[(2, 5)]").unwrap().text,
            "( 2 ) + ( 5 )"
        );
        assert_eq!(expand(source, "#form[[3]]").err().unwrap().code, "HUE-X002");
    }

    #[test]
    fn repeats_typed_captures_and_rejects_mismatched_lengths() {
        let source = "macro list { ($($x: expr),*) => { [$($x),*] } }";
        assert_eq!(expand(source, "#list[]").unwrap().text, "[ ]");
        assert_eq!(
            expand(source, "#list[1, 2 + 3, 4]").unwrap().text,
            "[ ( 1 ) , ( 2 + 3 ) , ( 4 ) ]"
        );
        let zip = "macro zip { ([$($x: ident),*], [$($y: ident),*]) => { [$($x + $y),*] } }";
        assert_eq!(
            expand(zip, "#zip[[a,b], [c,d]]").unwrap().text,
            "[ a + c , b + d ]"
        );
        assert_eq!(
            expand(zip, "#zip[[a,b], [c]]").err().unwrap().code,
            "HUE-X004"
        );
    }

    #[test]
    fn variadic_matching_stays_bounded_for_normal_comma_separated_lists() {
        let values = (0..128)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let source = "macro list { ($($x: expr),*) => { [$($x),*] } }";
        let output = expand(source, &format!("#list[{values}]")).unwrap();
        let (expression, errors) = syntax::parse_expression(2, &output.text);
        assert!(errors.is_empty(), "{errors:?}");
        let ExprKind::Array(values) = expression.unwrap().kind else {
            panic!("expected array")
        };
        assert_eq!(values.len(), 128);

        let source = "macro pair { ($left: type, $right: type) => { 1 } }";
        assert_eq!(
            expand(source, "#pair[Pair<i32, bool>, [i32; 3]]")
                .unwrap()
                .text,
            "1"
        );
    }

    #[test]
    fn reports_ambiguity_for_multiple_arms_and_for_a_single_pattern() {
        let ambiguous = "macro value { ($a: expr) => { 1 } ($a: tt) => { 2 } }";
        let error = expand(ambiguous, "#value[name]").err().unwrap();
        assert_eq!(error.code, "HUE-X003");
        assert_eq!(error.related.len(), 3);
        let split = "macro value { ($a: expr $b: expr) => { 1 } }";
        let error = expand(split, "#value[8 - 2 - 1]").err().unwrap();
        assert_eq!(error.code, "HUE-X003");
        assert!(
            error
                .related
                .last()
                .unwrap()
                .message
                .contains("more than one")
        );
    }

    #[test]
    fn definition_writes_absolute_paths_and_cannot_capture_caller_names() {
        let source =
            "macro call { ($x: expr) => { helper($x) + self::other($x) + super::parent($x) } }";
        let expanded = expand(source, "#call[helper]").unwrap();
        assert_eq!(
            expanded.text,
            "pkg :: defs :: helper ( ( helper ) ) + pkg :: defs :: other ( ( helper ) ) + pkg :: parent ( ( helper ) )"
        );
        let (declaration, span) = declaration("macro bad { ($x: expr) => { for x in $x {} } }");
        assert_eq!(
            compile(&declaration, span).err().unwrap()[0].code,
            "HUE-X001"
        );
    }

    #[test]
    fn pkg_prefix_uses_the_definition_root_and_preserves_captures() {
        let (declaration, definition) = declaration(
            "macro call { ($x: expr) => { pkg::first() + self::second() + super::third() + $x } }",
        );
        let (args, invocation) = args("#call[pkg::caller()]");
        let compiled = compile(&declaration, definition).unwrap();
        let expanded = expand_compiled(
            &compiled,
            &args,
            invocation,
            &["external".into(), "defs".into()],
        )
        .unwrap();
        assert_eq!(
            expanded.text,
            "external :: first ( ) + external :: defs :: second ( ) + external :: third ( ) + ( pkg :: caller ( ) )"
        );
    }
}
