use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::{Item, ItemKind, TokenKind, lex, parser};
use crate::diag::Span;

/// A token range measured in UTF-16 code units, as used by editor buffers.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct HighlightToken {
    pub start: usize,
    pub end: usize,
    pub kind: HighlightKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HighlightKind {
    Keyword,
    Modifier,
    Namespace,
    Type,
    Function,
    Method,
    Macro,
    Directive,
    Constant,
    Parameter,
    Property,
    EnumMember,
    Result,
    Variable,
}

#[derive(Default)]
pub(super) struct Highlighting {
    pub(super) roles: BTreeMap<usize, HighlightKind>,
    pub(super) values: Vec<(Span, bool)>,
    pub(super) locals: BTreeMap<String, Vec<Span>>,
    pub(super) postconditions: Vec<Span>,
    pub(super) variant_paths: Vec<(Span, Span)>,
}

/// Highlight an editor snapshot using the compiler lexer and recovering parser.
/// Resolve constant references within this file. Other modules are not loaded.
pub fn highlight(text: &str) -> Vec<HighlightToken> {
    let (tokens, _) = lex(0, text);
    let mut parser = parser(&tokens, text).expect("lexer always emits EOF");
    parser.highlighting = Some(Highlighting::default());
    let module = parser.module();
    let mut coloring = parser.highlighting.unwrap();
    let mut constants = BTreeSet::new();
    let mut variants = BTreeSet::from([("Option", "Some"), ("Option", "None")]);
    for item in &module.items {
        collect_names(item, &mut constants, &mut variants);
    }
    for (span, qualified) in coloring.values {
        let name = &text[span.start..span.end];
        let contains = |scope: &Span| scope.start <= span.start && span.end <= scope.end;
        let shadowed = !qualified
            && coloring
                .locals
                .get(name)
                .is_some_and(|ranges| ranges.iter().any(contains));
        if shadowed {
            continue;
        }
        if !qualified && name == "result" && coloring.postconditions.iter().any(contains) {
            coloring.roles.insert(span.start, HighlightKind::Result);
        } else if constants.contains(name) {
            coloring.roles.insert(span.start, HighlightKind::Constant);
        }
    }
    for (parent, variant) in coloring.variant_paths {
        let parent_name = &text[parent.start..parent.end];
        let variant_name = &text[variant.start..variant.end];
        if variants.contains(&(parent_name, variant_name)) {
            coloring.roles.insert(parent.start, HighlightKind::Type);
            coloring
                .roles
                .insert(variant.start, HighlightKind::EnumMember);
        }
    }

    let mut previous = 0;
    let mut utf16 = 0;
    tokens
        .into_iter()
        .filter_map(|token| {
            let kind = coloring.roles.get(&token.span.start).copied().or_else(|| {
                // Neutralize TextMate's contextual keyword matches when this is just a name.
                (token.kind == TokenKind::Ident).then_some(HighlightKind::Variable)
            })?;
            let span = token.span;
            utf16 += text[previous..span.start].encode_utf16().count();
            let start = utf16;
            utf16 += text[span.start..span.end].encode_utf16().count();
            previous = span.end;
            Some(HighlightToken {
                start,
                end: utf16,
                kind,
            })
        })
        .collect()
}

fn collect_names<'a>(
    item: &'a Item,
    constants: &mut BTreeSet<&'a str>,
    variants: &mut BTreeSet<(&'a str, &'a str)>,
) {
    match &item.kind {
        ItemKind::Attributed { item, .. } => collect_names(item, constants, variants),
        ItemKind::Static(declaration) if declaration.constant => {
            constants.insert(&declaration.name);
        }
        ItemKind::Enum(decl) => {
            variants.extend(
                decl.variants
                    .iter()
                    .map(|variant| (decl.name.as_str(), variant.name.as_str())),
            );
        }
        _ => {}
    }
}
