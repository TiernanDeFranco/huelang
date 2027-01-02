use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

use crate::diag::{Diagnostic, Span};
use crate::target::{SourceOs, FirmwareTarget};
use crate::resolve::{Project, TargetKind};

mod highlight;
use highlight::Highlighting;
pub use highlight::{HighlightKind, HighlightToken, highlight};

// Each word list drives live syntax and the keyword reference coverage test.
macro_rules! word_lookup {
    ($words:ident, $lookup:ident, $kind:ident { $($variant:ident => $spelling:literal),+ $(,)? }) => {
        pub const $words: &[&str] = &[$($spelling),+];
        fn $lookup(name: &str) -> Option<$kind> {
            match name {
                $($spelling => Some($kind::$variant),)+
                _ => None,
            }
        }
    };
}

word_lookup!(RESERVED_WORDS, reserved_word, TokenKind {
    Let => "let",
    Mut => "mut",
    Fn => "fn",
    Syscall => "syscall",
    Macro => "macro",
    Struct => "struct",
    Quote => "quote",
    Return => "return",
    Await => "await",
    If => "if",
    Else => "else",
    Match => "match",
    While => "while",
    Loop => "loop",
    For => "for",
    In => "in",
    Break => "break",
    Continue => "continue",
    Use => "use",
    As => "as",
    Trait => "trait",
    Impl => "impl",
    Requires => "requires",
    Ensures => "ensures",
    Invariant => "invariant",
    Assert => "assert",
    True => "true",
    False => "false",
    None => "None",
});

macro_rules! contextual_words {
    ($($variant:ident => $spelling:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        enum Word { $($variant),+ }

        impl Word {
            fn spelling(self) -> &'static str {
                match self { $(Self::$variant => $spelling),+ }
            }
        }

        pub const CONTEXTUAL_WORDS: &[&str] = &[$($spelling),+];
    };
}

contextual_words! {
    C => "C",
    System => "System",
    Abi => "abi",
    Layout => "layout",
    Align => "align",
    Allocator => "allocator",
    AssertEq => "assert_eq",
    AssertFail => "assert_fail",
    AssertNe => "assert_ne",
    Asset => "asset",
    Icon => "icon",
    Async => "async",
    Cancel => "cancel",
    CAbi => "c_abi",
    CDefine => "c_define",
    Check => "check",
    CInclude => "c_include",
    IncludeSource => "include_source",
    CLibraryPath => "c_library_path",
    Const => "const",
    Contract => "contract",
    Cost => "cost",
    Effects => "effects",
    Ens => "ens",
    Enum => "enum",
    Export => "export",
    Ffi => "ffi",
    Feature => "feature",
    From => "from",
    Implies => "implies",
    Inv => "inv",
    Is => "is",
    Link => "link",
    Pkg => "pkg",
    Pub => "pub",
    Provider => "provider",
    Unavailable => "unavailable",
    Req => "req",
    Serialize => "serialize",
    Default => "default",
    Where => "where",
    Forward => "forward",
    Spec => "spec",
    Static => "static",
    Symbol => "symbol",
    Target => "target",
    Trust => "trust",
    Trusted => "trusted",
    Unchecked => "unchecked",
    Type => "type",
}

const MAX_NESTING: usize = 128;
const EQUALITY_PRECEDENCE: u8 = 6;
const MAX_EXPRESSION_CHAIN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum TokenKind {
    Ident,
    Integer,
    Float,
    Char,
    Text,
    CBody,
    Let,
    Mut,
    Fn,
    Syscall,
    Macro,
    Struct,
    Quote,
    Return,
    Await,
    If,
    Else,
    Match,
    While,
    Loop,
    For,
    In,
    Break,
    Continue,
    Use,
    As,
    Trait,
    Impl,
    Requires,
    Ensures,
    Invariant,
    Assert,
    True,
    False,
    None,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Colon,
    PathSep,
    Semi,
    Comma,
    Dot,
    DotDot,
    Ellipsis,
    Arrow,
    FatArrow,
    At,
    Hash,
    Dollar,
    Tilde,
    Caret,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    And,
    Or,
    Bang,
    Eq,
    EqEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Coalesce,
    AddEq,
    SubEq,
    MulEq,
    DivEq,
    RemEq,
    Invalid,
    Eof,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Clone, Copy)]
enum CHeader {
    Start,
    Captures,
    Suffix(usize),
}

impl CHeader {
    fn body_can_start(self) -> bool {
        matches!(self, Self::Start | Self::Suffix(0))
    }

    fn after(self, token: TokenKind) -> Option<Self> {
        use TokenKind::*;
        match (self, token) {
            (Self::Start, LParen) => Some(Self::Captures),
            (Self::Captures, Ident | Comma) => Some(Self::Captures),
            (Self::Captures, RParen) => Some(Self::Suffix(0)),
            (Self::Suffix(depth), LParen | LBracket | LBrace) => Some(Self::Suffix(depth + 1)),
            (Self::Suffix(depth), RParen | RBracket | RBrace) => {
                depth.checked_sub(1).map(Self::Suffix)
            }
            (Self::Suffix(0), Semi | Let | Return | Use | Syscall) => Option::None,
            (Self::Suffix(depth), _) => Some(Self::Suffix(depth)),
            _ => Option::None,
        }
    }
}

pub fn lex(file: usize, text: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    lex_with_line_comments(file, text, |_| {})
}

fn decimal_digits_end(bytes: &[u8], mut end: usize) -> usize {
    while bytes
        .get(end)
        .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'_')
    {
        end += 1;
    }
    end
}

pub(crate) fn lex_with_line_comments(
    file: usize,
    text: &str,
    mut line_comment: impl FnMut(Span),
) -> (Vec<Token>, Vec<Diagnostic>) {
    use TokenKind::*;
    let bytes = text.as_bytes();
    let mut tokens: Vec<Token> = Vec::with_capacity((bytes.len() / 4 + 1).min(4096));
    let mut errors = Vec::new();
    let mut c_header: Option<CHeader> = Option::None;
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let byte = bytes[i];
        i += 1;
        let following = bytes.get(i).copied().unwrap_or_default();
        let kind = match byte {
            b if b.is_ascii_whitespace() => continue,
            b if b.is_ascii_alphabetic() || b == b'_' => {
                while bytes
                    .get(i)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                {
                    i += 1;
                }
                reserved_word(&text[start..i]).unwrap_or(Ident)
            }
            b if b.is_ascii_digit() => {
                i = decimal_digits_end(bytes, i);
                if tokens.last().is_some_and(|token| token.kind == Dot) {
                    // A run after a dot is a positional field, including `pair.0.1`.
                    Integer
                } else {
                    let fraction = bytes.get(i) == Some(&b'.')
                        && bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
                    if fraction {
                        i = decimal_digits_end(bytes, i + 2);
                    }
                    let exponent = matches!(bytes.get(i), Some(b'e' | b'E'));
                    if exponent {
                        i += 1;
                        if matches!(bytes.get(i), Some(b'+' | b'-')) {
                            i += 1;
                        }
                        if bytes.get(i).is_some_and(u8::is_ascii_digit) {
                            i = decimal_digits_end(bytes, i + 1);
                        }
                    }
                    if fraction || exponent { Float } else { Integer }
                }
            }
            quote @ (b'\"' | b'\'') => {
                let mut terminated = false;
                while let Some(&next) = bytes.get(i) {
                    match next {
                        b'\r' | b'\n' => break,
                        b'\\' => {
                            i += 1;
                            if bytes.get(i).is_some_and(|b| !matches!(*b, b'\r' | b'\n')) {
                                i += text[i..]
                                    .chars()
                                    .next()
                                    .expect("escape character")
                                    .len_utf8();
                            }
                        }
                        next if next == quote => {
                            i += 1;
                            terminated = true;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                let span = Span {
                    file,
                    start,
                    end: i,
                };
                if !terminated {
                    errors.push(Diagnostic::error(
                        "HUE-L003",
                        "Unterminated quoted literal",
                        span,
                    ));
                    Invalid
                } else {
                    match decode_literal(&text[start + 1..i - 1], quote, |_| {}) {
                        Ok(_) if quote == b'\'' => Char,
                        Ok(_) => Text,
                        Err(message) => {
                            errors.push(Diagnostic::error("HUE-L003", message, span));
                            Invalid
                        }
                    }
                }
            }
            b'/' if following == b'/' => {
                while bytes.get(i).is_some_and(|b| *b != b'\n') {
                    i += 1;
                }
                line_comment(Span::new(file, start, i));
                continue;
            }
            b'/' if following == b'*' => {
                i += 1;
                let mut depth = 1;
                while i < bytes.len() && depth != 0 {
                    match (bytes[i], bytes.get(i + 1).copied()) {
                        (b'/', Some(b'*')) => {
                            depth += 1;
                            i += 2;
                        }
                        (b'*', Some(b'/')) => {
                            depth -= 1;
                            i += 2;
                        }
                        _ => i += 1,
                    }
                }
                if depth != 0 {
                    errors.push(Diagnostic::error(
                        "HUE-L002",
                        "Unterminated block comment",
                        Span {
                            file,
                            start,
                            end: i,
                        },
                    ));
                }
                continue;
            }
            b':' if following == b':' => {
                i += 1;
                PathSep
            }
            b'-' if following == b'>' => {
                i += 1;
                Arrow
            }
            b'&' if following == b'&' => {
                i += 1;
                And
            }
            b'|' if following == b'|' => {
                i += 1;
                Or
            }
            b'?' if following == b'?' => {
                i += 1;
                Coalesce
            }
            b'=' if following == b'>' => {
                i += 1;
                FatArrow
            }
            b'=' if following == b'=' => {
                i += 1;
                EqEq
            }
            b'!' if following == b'=' => {
                i += 1;
                Ne
            }
            b'<' if following == b'=' => {
                i += 1;
                Le
            }
            b'>' if following == b'=' => {
                i += 1;
                Ge
            }
            b'+' if following == b'=' => {
                i += 1;
                AddEq
            }
            b'-' if following == b'=' => {
                i += 1;
                SubEq
            }
            b'*' if following == b'=' => {
                i += 1;
                MulEq
            }
            b'/' if following == b'=' => {
                i += 1;
                DivEq
            }
            b'%' if following == b'=' => {
                i += 1;
                RemEq
            }
            b'(' => LParen,
            b')' => RParen,
            b'{' => LBrace,
            b'}' => RBrace,
            b'[' => LBracket,
            b']' => RBracket,
            b':' => Colon,
            b';' => Semi,
            b',' => Comma,
            b'.' if following == b'.' && bytes.get(i + 1) == Some(&b'.') => {
                i += 2;
                Ellipsis
            }
            b'.' if following == b'.' => {
                i += 1;
                DotDot
            }
            b'.' => Dot,
            b'@' => At,
            b'#' => Hash,
            b'$' => Dollar,
            b'~' => Tilde,
            b'^' => Caret,
            b'+' => Plus,
            b'-' => Minus,
            b'*' => Star,
            b'/' => Slash,
            b'%' => Percent,
            b'&' => Amp,
            b'!' => Bang,
            b'=' => Eq,
            b'<' => Lt,
            b'>' => Gt,
            _ => {
                let character = text[start..].chars().next().expect("character boundary");
                i = start + character.len_utf8();
                errors.push(Diagnostic::error(
                    "HUE-L001",
                    format!("Unexpected character {character:?}"),
                    Span {
                        file,
                        start,
                        end: i,
                    },
                ));
                Invalid
            }
        };
        let span = Span::new(file, start, i);
        if kind == LBrace && c_header.is_some_and(CHeader::body_can_start) {
            tokens.push(Token { kind, span });
            if let Some(end) = scan_c_body(bytes, i) {
                tokens.push(Token {
                    kind: CBody,
                    span: Span::new(file, i, end),
                });
                tokens.push(Token {
                    kind: RBrace,
                    span: Span::new(file, end, end + 1),
                });
                i = end + 1;
            } else {
                errors.push(Diagnostic::error(
                    "HUE-L004",
                    "Unterminated trusted C block",
                    span,
                ));
                i = bytes.len();
                break;
            }
            c_header = Option::None;
            continue;
        }
        c_header = if kind == Ident
            && &text[start..i] == "C"
            && tokens.last().is_some_and(|token| {
                token.kind == Ident && &text[token.span.start..token.span.end] == "trusted"
            }) {
            Some(CHeader::Start)
        } else {
            c_header.and_then(|header| header.after(kind))
        };
        tokens.push(Token { kind, span });
    }
    tokens.push(Token {
        kind: Eof,
        span: Span {
            file,
            start: i,
            end: i,
        },
    });
    (tokens, errors)
}

// Follow C11's trigraph and line-splicing rules without changing the source bytes
// or the offsets later used by the C compiler's diagnostics.
fn c_byte(bytes: &[u8], at: &mut usize) -> Option<(usize, u8)> {
    loop {
        let start = *at;
        let mut byte = *bytes.get(start)?;
        *at += 1;
        if byte == b'?' && bytes.get(*at) == Some(&b'?') {
            let translated = match bytes.get(*at + 1) {
                Some(b'=') => Some(b'#'),
                Some(b'/') => Some(b'\\'),
                Some(b'\'') => Some(b'^'),
                Some(b'(') => Some(b'['),
                Some(b')') => Some(b']'),
                Some(b'!') => Some(b'|'),
                Some(b'<') => Some(b'{'),
                Some(b'>') => Some(b'}'),
                Some(b'-') => Some(b'~'),
                _ => None,
            };
            if let Some(translated) = translated {
                *at += 2;
                byte = translated;
            }
        }
        if byte == b'\\' {
            let endline = match bytes.get(*at..) {
                Some([b'\r', b'\n', ..]) => 2,
                Some([b'\n' | b'\r', ..]) => 1,
                _ => 0,
            };
            if endline != 0 {
                *at += endline;
                continue;
            }
        }
        return Some((start, byte));
    }
}

fn scan_c_body(bytes: &[u8], mut at: usize) -> Option<usize> {
    let mut depth = 0_usize;
    let mut line_start = true;
    let mut directive = false;
    while let Some((start, byte)) = c_byte(bytes, &mut at) {
        if byte == b'\n' || byte == b'\r' {
            line_start = true;
            directive = false;
            continue;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let mut next = at;
        let following = c_byte(bytes, &mut next).map(|(_, byte)| byte);
        match (byte, following) {
            (b'/', Some(b'/')) => {
                at = next;
                while let Some((_, next)) = c_byte(bytes, &mut at) {
                    if matches!(next, b'\r' | b'\n') {
                        break;
                    }
                }
                line_start = true;
                directive = false;
                continue;
            }
            (b'/', Some(b'*')) => {
                at = next;
                let mut star = false;
                loop {
                    let (_, byte) = c_byte(bytes, &mut at)?;
                    if star && byte == b'/' {
                        break;
                    }
                    star = byte == b'*';
                }
                continue;
            }
            (quote @ (b'"' | b'\''), _) => {
                while let Some((_, next)) = c_byte(bytes, &mut at) {
                    if matches!(next, b'\r' | b'\n') {
                        // Let the native compiler diagnose a malformed literal.
                        line_start = true;
                        directive = false;
                        break;
                    }
                    if next == quote {
                        line_start = false;
                        break;
                    }
                    if next == b'\\' {
                        c_byte(bytes, &mut at)?;
                    }
                }
                continue;
            }
            (b'#', _) | (b'%', Some(b':')) if line_start => {
                directive = true;
                if byte == b'%' {
                    at = next;
                }
            }
            (b'{', _) | (b'<', Some(b'%')) if !directive => {
                depth += 1;
                if byte == b'<' {
                    at = next;
                }
            }
            (b'}', _) | (b'%', Some(b'>')) if !directive => {
                if depth == 0 && bytes[start] == b'}' {
                    return Some(start);
                }
                depth = depth.saturating_sub(1);
                if byte == b'%' {
                    at = next;
                }
            }
            _ => {}
        }
        line_start = false;
    }
    None
}

fn decode_literal(
    contents: &str,
    quote: u8,
    mut emit: impl FnMut(char),
) -> Result<(), &'static str> {
    let mut count = 0;
    let mut chars = contents.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            count += 1;
            emit(ch);
            continue;
        }
        let escaped = match chars.next() {
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some('0') => '\0',
            Some('\\') => '\\',
            Some('\'') => '\'',
            Some('"') => '"',
            Some('u') if chars.next() == Some('{') => {
                let mut value = 0_u32;
                let mut digits = 0;
                loop {
                    let Some(ch) = chars.next() else {
                        return Err("Unterminated Unicode escape");
                    };
                    if ch == '}' && digits > 0 {
                        break;
                    }
                    let digit = ch
                        .to_digit(16)
                        .ok_or("Expected a hexadecimal Unicode escape")?;
                    digits += 1;
                    if digits > 6 {
                        return Err("A Unicode escape allows up to six hex digits");
                    }
                    value = value * 16 + digit;
                }
                char::from_u32(value).ok_or("Escape must encode a Unicode scalar value")?
            }
            _ => return Err("Unknown escape in quoted literal"),
        };
        count += 1;
        emit(escaped);
    }
    if quote == b'\'' && count != 1 {
        Err("Character literal must contain exactly one Unicode scalar value")
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Module {
    pub items: Vec<Item>,
}

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    #[default]
    Private,
    Package,
    Export,
}

impl Visibility {
    pub fn is_exported(self) -> bool {
        self == Self::Export
    }

    pub(crate) fn denial(self) -> &'static str {
        match self {
            Self::Private => "is private to its file",
            Self::Package => "is package-visible and cannot be accessed from another package",
            Self::Export => "is exported",
        }
    }

    pub fn is_private(self) -> bool {
        self == Self::Private
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Item {
    pub visibility: Visibility,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ItemKind {
    Function(Function),
    Ffi(Vec<Item>),
    CSource(CSource),
    CImport {
        path: String,
        span: Span,
    },
    Macro(MacroDecl),
    MacroFunction(ProceduralMacro),
    Struct(StructDecl),
    Enum(EnumDecl),
    TypeAlias {
        name: String,
        ty: Type,
    },
    Static(StaticDecl),
    Attributed {
        attributes: Vec<Attribute>,
        item: Box<Item>,
    },
    Directive(Directive),
    Trait(TraitDecl),
    Impl(ImplDecl),
    InherentImpl(InherentImplDecl),
    Use {
        path: Vec<String>,
        alias: Option<String>,
    },
    UseGroup(Vec<Item>),
    UseImpl {
        trait_ty: Type,
        target: Type,
    },
    DeclarationMacro(Attribute),
    Provider(ProviderDecl),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StaticDecl {
    pub name: String,
    pub constant: bool,
    pub mutable: bool,
    pub ty: Type,
    pub initial: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Delimiter {
    Parenthesis,
    Bracket,
    Brace,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TokenTree {
    Token {
        kind: TokenKind,
        text: String,
        span: Span,
    },
    Group {
        delimiter: Delimiter,
        children: Vec<TokenTree>,
        span: Span,
    },
}

impl TokenTree {
    pub fn span(&self) -> Span {
        match self {
            Self::Token { span, .. } | Self::Group { span, .. } => *span,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MacroDecl {
    pub name: String,
    pub arms: Vec<MacroArm>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MacroArm {
    pub pattern: Vec<TokenTree>,
    pub template: Vec<TokenTree>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProceduralMacro {
    pub name: String,
    pub params: Vec<SyntaxParam>,
    pub ret: Type,
    pub body: Block,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SyntaxParam {
    pub name: String,
    pub variadic: bool,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Attribute {
    pub path: Vec<String>,
    pub arguments: Option<Vec<TokenTree>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EnumDecl {
    pub name: String,
    pub generics: Vec<String>,
    pub variants: Vec<EnumVariant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VariantForm {
    Unit,
    Tuple,
    Named,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EnumVariant {
    pub name: String,
    pub visibility: Option<Visibility>,
    pub form: VariantForm,
    pub fields: Vec<StructField>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StructDecl {
    pub name: String,
    pub invariants: Vec<Expr>,
    pub generics: Vec<String>,
    pub capacity_param: Option<String>,
    pub c_layout: bool,
    pub minimum_align: Option<u8>,
    pub fields: Vec<StructField>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StructField {
    pub visibility: Visibility,
    pub name: String,
    pub ty: Type,
    pub serialization: Option<FieldSerialization>,
    pub forward: bool,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FieldSerialization {
    Skip(Span),
    Rename { name: String, span: Span },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Directive {
    pub name: String,
    pub argument: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderDecl {
    pub name: String,
    pub methods: Vec<Method>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TraitDecl {
    pub associated: Option<String>,
    #[serde(default)]
    pub additional_associated: Vec<String>,
    #[serde(default)]
    pub associated_parameters:Vec<TraitParameter>,
    #[serde(default)]
    pub input_parameters:Vec<TraitParameter>,
    #[serde(default)]
    pub where_predicates:Vec<WherePredicate>,
    pub name: String,
    pub generics: Vec<String>,
    pub methods: Vec<Method>,
}

impl TraitDecl {
    pub fn associated_names(&self) -> impl Iterator<Item = &String> {
        self.associated.iter().chain(self.additional_associated.iter())
    }
    /// The ordinary verifier stores output names after input names in its
    /// internal type argument list; source-level output identity stays separate.
    pub fn input_generics(&self) -> &[String] {
        &self.generics[..self.generics.len().saturating_sub(self.associated_names().count())]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TraitParameter {
    pub name:String,
    pub bound:Option<Type>,
    pub default:Option<Type>,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WherePredicate {
    pub subject:Type,
    pub bound:Type,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AssociatedValue {
    Type(Type),
    CLayout(Vec<StructField>),
    // Compiler normalization only. The source AST retains header arguments.
    Infer,
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AssociatedDef {
    pub capacity: Option<String>,
    pub name: String,
    pub generics: Vec<String>,
    pub value: AssociatedValue,
    #[serde(default)]
    pub additional: Vec<(String, AssociatedValue)>,
}

impl AssociatedDef {
    pub fn names(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.name).chain(self.additional.iter().map(|(name, _)| name))
    }
    pub fn into_values(self) -> impl Iterator<Item = (String, AssociatedValue)> {
        std::iter::once((self.name,self.value)).chain(self.additional)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImplDecl {
    pub associated: Option<Box<AssociatedDef>>,
    #[serde(default)]
    pub plain_generics: Vec<String>,
    #[serde(default)]
    pub plain_capacity: Option<String>,
    #[serde(default)]
    pub generic_parameters:Vec<TraitParameter>,
    #[serde(default)]
    pub where_predicates:Vec<WherePredicate>,
    pub trait_ty: Type,
    pub target: Type,
    pub methods: Vec<Method>,
}

impl ImplDecl {
    pub fn pattern_params(&self) -> (&[String], Option<&str>) {
        match &self.associated {
            Some(def) => (&def.generics, def.capacity.as_deref()),
            None => (&self.plain_generics, self.plain_capacity.as_deref()),
        }
    }
    pub fn is_open_pattern(&self) -> bool {
        let (types, capacity)=self.pattern_params();
        !types.is_empty() || capacity.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InherentImplDecl {
    /// Explicit outer OS/named target selector reached this implementation.
    #[serde(default)]
    pub target_selected: bool,
    pub generics: Vec<String>,
    pub trait_bound: Option<Type>,
    pub capacity: Option<String>,
    pub target: Type,
    pub methods: Vec<Method>,
    #[serde(default)]
    pub native_bindings: Vec<ProviderMethodBinding>,
    #[serde(default)]
    pub unavailable_methods: Vec<ProviderUnavailableMethod>,
}

/// A provider-only direct binding to an existing function, not a scoped import.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderMethodBinding {
    pub path: Vec<String>,
    pub name: String,
    pub span: Span,
}

/// A selected target explicitly declines a single provider method.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderUnavailableMethod {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Method {
    pub visibility: Option<Visibility>,
    pub function: Function,
    pub has_body: bool,
    pub span: Span,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AllocationEffect {
    #[default]
    Free,
    MayAllocate,
}

impl AllocationEffect {
    pub(crate) fn from_marker(marked: bool) -> Self {
        if marked {
            Self::MayAllocate
        } else {
            Self::Free
        }
    }
}

// Only the parser's built-in #threaded lowering can construct these
// origins. A source or macro-produced identifier never confers bridge authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct ThreadArtifactId {
    file: usize,
    start: usize,
    ordinal: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) enum FunctionOrigin {
    #[default]
    Authored,
    ThreadWorker(ThreadArtifactId),
    ThreadCopyBridge(ThreadArtifactId),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Function {
    pub(crate) origin: FunctionOrigin,
    pub name: String,
    pub kind: FunctionKind,
    pub allocation: AllocationEffect,
    pub header: Span,
    pub generics: Vec<String>,
    pub copy_generics: Vec<String>,
    pub value_params: Vec<String>,
    pub trait_bound: Option<Type>,
    pub second_trait_bound: Option<Type>,
    pub ffi: Option<FfiInterface>,
    pub foreign: Option<ForeignDeclaration>,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub permissions: Option<Box<PermissionClause>>,
    pub cost: Option<Box<CostClause>>,
    pub async_contract: Option<Box<AsyncContract>>,
    pub runtime_requirement: Option<Span>,
    pub body: Arc<Block>,
}

/// Proof clauses at suspension and cancellation boundaries.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AsyncContract {
    pub suspend: Vec<Expr>,
    pub cancel: Vec<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FunctionKind {
    Runtime,
    Predicate,
    Lemma,
    Spec,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PermissionClause {
    pub entries: Vec<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CostClause {
    pub condition: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ForeignDeclaration {
    pub trust: Option<Directive>,
    pub contract: bool,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum FfiAbi {
    #[default]
    C,
    System,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct FfiInterface {
    pub abi: FfiAbi,
    pub library: Option<String>,
    pub symbol: Option<String>,
    pub export: bool,
    pub trusted_caller: bool,
    /// Reserved selected ThreadRegistry dispatch metadata, never a callable.
    #[serde(default)]
    pub thread_copy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CSource {
    pub text: String,
    /// The byte range inside the braces, including its original whitespace.
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InlineC {
    pub captures: Vec<String>,
    pub ret: Option<Type>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub permissions: Option<PermissionClause>,
    pub source: CSource,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Param {
    pub name: String,
    pub mutable: bool,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

/// An authored associated output in a trait reference. The optional name
/// is resolved against its declaration, never against an arbitrary type name.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AssociatedArgument {
    pub name: Option<String>,
    pub value: Type,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TypeKind {
    Named(Vec<String>),
    /// Internal type from a C header, not a spelling in Hue source.
    COpaque {
        tag: String,
        is_union: bool,
        header: std::sync::Arc<std::path::PathBuf>,
    },
    Generic(Vec<String>, Vec<Type>),
    /// Input arguments and implementor outputs remain distinct until the
    /// resolved trait identity validates them.
    AssociatedRef {
        path: Vec<String>,
        inputs: Vec<Type>,
        #[serde(default)]
        input_names:Vec<Option<String>>,
        outputs: Vec<AssociatedArgument>,
    },
    /// A type-position projection, not expression indexing.
    Projection(Box<Type>, String),
    /// Named enum subset in type position; one-member spellings are
    /// disambiguated from associated projections by nominal resolution.
    EnumSubset(Box<Type>, Vec<String>),
    CapacityGeneric(Vec<String>, Vec<Type>, usize),
    /// A capacity expression awaiting a compile-time value specialization.
    CapacityExpression(Vec<String>, Vec<Type>, Box<Expr>),
    Function {
        params: Vec<Type>,
        ret: Box<Type>,
        allocation: AllocationEffect,
    },
    Unit,
    Tuple(Vec<Type>),
    InlineArray(Box<Type>, usize),
    /// Open array receiver/field. Resolved before ordinary type checking.
    ArrayParam(Box<Type>, String),
    /// Checked integer arithmetic over a specialized extent parameter.
    ArrayExtent(Box<Type>, Box<Expr>),
    HeapArray(Box<Type>),
    Owner(Box<Type>),
    Slice(Box<Type>),
    Option(Box<Type>),
    RawPointer {
        mutable: bool,
        inner: Box<Type>,
    },
    Pointer {
        mutable: bool,
        inner: Box<Type>,
    },
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StmtKind {
    Allocator(Directive),
    Let {
        name: String,
        mutable: bool,
        ty: Option<Type>,
        init: Option<Expr>,
    },
    LetDestructure {
        pattern: ProductPattern,
        ty: Option<Type>,
        init: Expr,
    },
    Expr(Expr),
    Assert(Expr),
    Check(Expr),
    Trust(Expr, String),
    UncheckedRead {
        name: String,
        value: Expr,
        reason: String,
    },
    Return(Option<Expr>),
    RequirementFailed,
    Break,
    Continue,
    While {
        condition: Expr,
        invariants: Vec<Expr>,
        body: Block,
    },
    Loop {
        invariants: Vec<Expr>,
        body: Block,
    },
    For {
        binding: ForBinding,
        iterable: Expr,
        invariants: Vec<Expr>,
        body: Block,
    },
    ForFields {
        name: String,
        source: Expr,
        body: Block,
    },
    ForRange {
        staged: bool,
        name: String,
        start: Expr,
        end: Expr,
        invariants: Vec<Expr>,
        body: Block,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ForBinding {
    Name(String),
    Product(ProductPattern),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

/// Bare identifier arguments can name either a type or a compile-time value.
/// Only the resolved declaration can disambiguate a direct call.
pub(crate) fn bare_type_arguments(arguments: &[Expr]) -> Option<Vec<Type>> {
    arguments.iter().map(|argument| match &argument.kind {
        ExprKind::Path(path) if path.len() == 1 => Some(Type {
            kind: TypeKind::Named(path.clone()), span: argument.span,
        }),
        _ => None,
    }).collect()
}


#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Quotation {
    pub tokens: Vec<TokenTree>,
    pub interpolations: Vec<QuoteInterpolation>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QuoteInterpolation {
    pub span: Span,
    pub expression: Expr,
}

/// Preserve authored delimiters until the staged name is resolved. A token
/// group alone cannot distinguish an imported macro from an ordinary function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StageInvocationForm {
    Macro,
    Function(AllocationEffect),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExprKind {
    Int(u128),
    /// The two IEEE widths are rounded independently from decimal source.
    Float {
        single: u32,
        double: u64,
        decimal: String,
    },
    Char(char),
    Text(String),
    InlineC(Box<InlineC>),
    Comptime(Box<Expr>),
    ComptimeBlock(Block),
    StageInvoke {
        path: Vec<String>,
        args: Vec<TokenTree>,
        form: StageInvocationForm,
        /// Authored final name for ordinary local shadowing even when a
        /// scoped import rewrote the resolved path to a hidden alias.
        name_span: Span,
        /// Exact authored outer delimiter span for a resolved repair hint.
        arguments_span: Span,
        // Ordinary arguments are parsed after resolving the callee; preserve
        // the lexical import scope of the original expression.
        argument_imports: Vec<BTreeMap<String, (String, Span)>>,
    },
    Quote(Quotation),
    Bool(bool),
    None,
    Path(Vec<String>),
    TraitMethodPath(TraitMethodPath),
    /// A direct function specialization whose integer arguments must be
    /// resolved by its enclosing value-generic instance.
    ValuePath {
        path: Vec<String>,
        arguments: Vec<Expr>,
    },
    /// Explicit mixed type/value direct call. An empty value expression list
    /// means the path already contains its selected synthetic value member.
    MixedValuePath {
        path: Vec<String>, types: Vec<Type>, arguments: Vec<Expr>,
        // A receiver's associated selector, resolved only once its value
        // arguments have been specialized.
        member: Option<String>,
        method_types: Vec<Type>,
    },
    Layout(LayoutQuery, Box<Type>),
    FieldsOf(Box<Type>),
    Unit,
    Tuple(Vec<Expr>),
    Array(Vec<Expr>),
    /// A local copied into each slot of a specialized fixed array.
    RepeatLocal(String, Box<Expr>),
    HeapArray(Vec<Expr>),
    Await(Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    IsVariant(Box<Expr>, Vec<String>),
    Assign(AssignOp, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>, AllocationEffect),
    Method(Box<Expr>, String, Vec<Expr>, AllocationEffect),
    Field(Box<Expr>, String, Span),
    Record(Vec<String>, Vec<FieldInit>),
    Index(Box<Expr>, Box<Expr>),
    Subslice {
        base: Box<Expr>,
        start: Box<Expr>,
        end: Box<Expr>,
    },
    Quantified {
        binder: String,
        start: Box<Expr>,
        end: Box<Expr>,
        predicate: Box<Expr>,
    },
    Block(Block),
    Match(Box<Expr>, Vec<MatchArm>),
    If {
        staged: bool,
        condition: Box<Expr>,
        then_block: Block,
        else_expr: Option<Box<Expr>>,
    },
    Error,
    /// A lexical nonescaping callback literal.
    ArrowClosure { params: Vec<ClosureParam>, body: Box<Expr> },
    /// Resolved, declared build input. Never parsed as per-byte tokens.
    AssetBytes { bytes: std::sync::Arc<[u8]>, text: bool },
    /// Internal staged query produced only by the shipped GPU prepare macro.
    GpuKernelArtifact { path: Vec<String>, width: u32, resident: bool, packed8: bool, f16_bits: bool, wide128: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClosureParam {
    pub name: String,
    pub ty: Option<Type>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LayoutQuery {
    Size,
    Align,
    FieldCount,
    Offset(String, Span),
    IsCopy,
    NeedsDrop,
    HasNativeLayout,
    HasField(String, Span),
    SameType(Box<Type>),
    FieldIs(String, Span, Box<Type>),
    IsArray,
    ArrayLen,
    ArrayElementIs(Box<Type>),
    IsSimd,
    IsSimdMask,
    SimdLanes,
    SimdLaneIs(Box<Type>),
    IsInteger,
    IsSignedInteger,
    IsFloat,
    TargetHosted,
    TargetOs(String),
    TargetArch(String),
    TargetAbi(String),
    TargetFeature(String),
    TargetShaderBackend(String),
    Implements(Box<Type>),
}

/// Reserved heads of unqualified layout-query syntax. Pattern templates
/// share this parser classification, not ordinary function-name resolution.
pub(crate) fn is_layout_query_name(name: &str) -> bool {
    matches!(name, "size_of" | "align_of" | "offset_of" | "field_count" | "is_copy"
        | "needs_drop" | "has_native_layout" | "has_field" | "same_type" | "field_is"
        | "is_array" | "array_len" | "array_element_is" | "is_simd" | "is_simd_mask"
        | "simd_lanes" | "simd_lane_is" | "is_integer" | "is_signed_integer"
        | "is_float" | "implements")
}

impl LayoutQuery {
    pub(crate) fn is_predicate(&self) -> bool {
        matches!(self, Self::IsCopy | Self::NeedsDrop | Self::HasNativeLayout | Self::HasField(..) | Self::SameType(..) | Self::FieldIs(..) | Self::IsArray | Self::ArrayElementIs(..) | Self::IsSimd | Self::IsSimdMask | Self::SimdLaneIs(..) | Self::IsInteger | Self::IsSignedInteger | Self::IsFloat | Self::TargetHosted | Self::TargetOs(..) | Self::TargetArch(..) | Self::TargetAbi(..) | Self::TargetFeature(..) | Self::TargetShaderBackend(..) | Self::Implements(..))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TraitMethodPath {
    pub trait_path: Vec<String>,
    pub arguments: Vec<Type>,
    pub target: Option<String>,
    pub method: String,
    pub method_types: Vec<Type>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MatchArm {
    pub pattern: MatchPattern,
    pub span: Span,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MatchPattern {
    Bool(bool),
    None,
    Some(String),
    Variant {
        path: Vec<String>,
        payload: VariantPattern,
    },
    Wildcard,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VariantPattern {
    Unit,
    Tuple(Vec<PayloadPattern>),
    Named(Vec<NamedPayloadPattern>),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProductPattern {
    Tuple(Vec<PayloadPattern>),
    Record(Vec<String>, Vec<NamedPayloadPattern>),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PayloadPattern {
    Bind(String),
    Wildcard,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NamedPayloadPattern {
    pub name: String,
    pub pattern: PayloadPattern,
    pub span: Span,
}

fn payload_bindings<'a>(
    tuple: &'a [PayloadPattern],
    named: &'a [NamedPayloadPattern],
) -> impl Iterator<Item = &'a str> {
    tuple
        .iter()
        .chain(named.iter().map(|field| &field.pattern))
        .filter_map(|binding| match binding {
            PayloadPattern::Bind(name) => Some(name.as_str()),
            PayloadPattern::Wildcard => None,
        })
}

impl VariantPattern {
    pub(crate) fn bindings(&self) -> impl Iterator<Item = &str> {
        let (tuple, named): (&[_], &[_]) = match self {
            Self::Unit => (&[], &[]),
            Self::Tuple(items) => (items, &[]),
            Self::Named(fields) => (&[], fields),
        };
        payload_bindings(tuple, named)
    }
}

impl ProductPattern {
    pub(crate) fn bindings(&self) -> impl Iterator<Item = &str> {
        let (tuple, named): (&[_], &[_]) = match self {
            Self::Tuple(items) => (items, &[]),
            Self::Record(_, fields) => (&[], fields),
        };
        payload_bindings(tuple, named)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FieldInit {
    pub name: String,
    pub span: Span,
    pub value: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UnOp {
    Neg,
    Not,
    Alloc,
    Destroy,
    Addr,
    AddrMut,
    RawAddr,
    RawAddrMut,
    Deref,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Coalesce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

pub fn parse(file: usize, text: &str) -> (Module, Vec<Diagnostic>) {
    let (tokens, mut errors) = lex(file, text);
    let (module, parse_errors) = parse_tokens(&tokens, text);
    errors.extend(parse_errors);
    (module, errors)
}

pub fn parse_tokens(tokens: &[Token], text: &str) -> (Module, Vec<Diagnostic>) {
    let (module, errors, _) = parse_tokens_with_staging(tokens, text);
    (module, errors)
}

pub(crate) fn parse_tokens_with_staging(
    tokens: &[Token],
    text: &str,
) -> (Module, Vec<Diagnostic>, bool) {
    let parsed = parse_declarations(tokens, text, None);
    (parsed.body, parsed.errors, parsed.has_staging)
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct CapacityUse {
    pub path: Vec<String>,
    pub values: Vec<usize>,
    pub span: Span,
}

/// Evaluate layout arithmetic without runtime work or wrapping. A symbolic
/// argument must be the exact bound capacity name. The separate computed-size
/// cap protects AST expansion and verifier memory; literal arrays retain their
/// existing limits. No runtime calls or other expressions run in a type.
pub(crate) fn computed_extent(
    expr: &Expr,
    binding: Option<(&str, usize)>,
) -> Result<usize, &'static str> {
    computed_extent_with(expr, binding.as_slice())
}

pub(crate) fn computed_extent_with(
    expr: &Expr,
    bindings: &[(&str, usize)],
) -> Result<usize, &'static str> {
    fn calc(expr: &Expr, bind: &[(&str, usize)]) -> Result<u128, &'static str> {
        match &expr.kind {
            ExprKind::Int(n) => Ok(*n),
            ExprKind::Path(p) if p.len() == 1 => bind
                .iter()
                .find(|(name, _)| *name == p[0])
                .map(|(_, n)| *n as u128)
                .ok_or("unbound compile-time array extent"),
            ExprKind::Binary(op, a, b) => {
                let a = calc(a, bind)?;
                let b = calc(b, bind)?;
                let value = match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    BinOp::Div => a.checked_div(b),
                    BinOp::Rem => a.checked_rem(b),
                    _ => return Err("array extent requires integer +, -, *, / or %"),
                };
                value.ok_or("array extent arithmetic overflow, underflow or division by zero")
            }
            _ => Err("array extent requires integer arithmetic over its bound constant"),
        }
    }
    let n = calc(expr, bindings)?;
    if !(1..=4096).contains(&n) {
        return Err("computed array extent must be 1 to 4096 elements (specialization budget)");
    }
    Ok(n as usize)
}

pub(crate) fn capacity_value(member: &str) -> Option<usize> {
    member.strip_prefix('<')?.strip_suffix('>')?.parse().ok()
}

pub(crate) fn value_arguments(member: &str) -> Option<Vec<usize>> {
    let args = member
        .strip_prefix('<')?
        .strip_suffix('>')?
        .split(',')
        .map(str::parse)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (args.len() <= 8 && !args.is_empty()).then_some(args)
}

pub(crate) fn value_member(values: &[usize]) -> String {
    format!(
        "<{}>",
        values
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",")
    )
}

pub(crate) struct DeclarationParse {
    pub body: Module,
    pub errors: Vec<Diagnostic>,
    pub has_staging: bool,
    pub inactive: Vec<Span>,
    pub capacity_uses: Vec<CapacityUse>,
    pub authored_scoped_imports: BTreeMap<(usize,usize), (Vec<String>, Option<String>)>,
}

/// Structural parsing and highlighting keep both branches. The resolver also
/// requests inactive ranges to exclude from token-based module discovery.
pub(crate) fn parse_declarations(
    tokens: &[Token],
    text: &str,
    os: Option<SourceOs>,
) -> DeclarationParse {
    parse_declarations_with_features(tokens, text, os, None)
}

pub(crate) fn parse_declarations_with_features<'a>(
    tokens: &'a [Token],
    text: &'a str,
    os: Option<SourceOs>,
    features: Option<&'a BTreeSet<String>>,
) -> DeclarationParse {
    parse_declarations_with_target(tokens,text,os,features,None,None,TargetKind::Hosted,None,false)
}

/// Every compiler-backed parser, including generated declarations, uses the
/// same effective project projection. Structural tooling has no projection.
pub(crate) fn parse_declarations_for_project<'a>(
    tokens: &'a [Token], text: &'a str, project: &'a Project,
) -> DeclarationParse {
    parse_project_declarations(tokens, text, project, false)
}

fn parse_project_declarations<'a>(tokens: &'a [Token], text: &'a str, project: &'a Project, authored: bool) -> DeclarationParse {
    parse_declarations_with_target(tokens, text, Some(project.source_os),
        project.external_target.as_ref().map(|target| &target.features),
        Some(project.shader_backend.name()),
        project.external_target.as_ref().and_then(|target| target.name.as_deref()),
        project.target, project.firmware, authored)
}

/// Entry projection is shared by ordinary resolution and the authored import
/// query. A root source directive may change which declarations are active,
/// even when it occurs after a target-gated import.
pub(crate) fn parse_entry_declarations(
    tokens: &[Token], text: &str, project: &mut Project,
    infer_target: bool, default_metal: bool, authored: bool,
) -> DeclarationParse {
    let mut parsed = parse_project_declarations(tokens, text, project, authored);
    let freestanding = project.target != TargetKind::Freestanding && infer_target
        && parsed.body.items.iter().any(|item| matches!(&item.kind,
            ItemKind::Directive(d) if d.name=="target" && matches!(&d.argument.kind,ExprKind::Path(p) if p.as_slice()==["freestanding"])));
    let foreign_abi = default_metal && parsed.body.items.iter().any(|item| matches!(&item.kind,
        ItemKind::Directive(d) if d.name=="c_abi" && matches!(&d.argument.kind,ExprKind::Path(p) if p.as_slice()==["win64"] || p.as_slice()==["sysv64"] || p.as_slice()==["aapcs64"])));
    if freestanding || foreign_abi {
        if freestanding { project.source_os=SourceOs::Other; project.target=TargetKind::Freestanding; }
        if default_metal { project.shader_backend=crate::shader::ShaderBackend::Vulkan; }
        parsed = parse_project_declarations(tokens, text, project, authored);
    }
    parsed
}

fn parse_declarations_with_target<'a>(
    tokens: &'a [Token], text: &'a str, os: Option<SourceOs>,
    features: Option<&'a BTreeSet<String>>, shader_backend: Option<&'static str>, target_name: Option<&'a str>,
    environment: TargetKind, firmware: Option<FirmwareTarget>, authored: bool,
) -> DeclarationParse {
    let Some(mut parser) = parser(tokens, text) else {
        return DeclarationParse {
            body: Module { items: Vec::new() },
            errors: Vec::new(),
            has_staging: false,
            inactive: Vec::new(),
            capacity_uses: Vec::new(),
            authored_scoped_imports: BTreeMap::new(),
        };
    };
    parser.os = os;
    parser.features = features;
    parser.shader_backend = shader_backend;
    parser.target_name = target_name;
    parser.environment = environment;
    parser.firmware = firmware;
    parser.authored_scoped_imports = authored.then(BTreeMap::new);
    let body = parser.module();
    DeclarationParse {
        body,
        errors: parser.errors,
        has_staging: parser.has_staging,
        inactive: parser.inactive,
        capacity_uses: parser.capacity_uses,
        authored_scoped_imports: parser.authored_scoped_imports.unwrap_or_default(),
    }
}

fn parser<'a>(tokens: &'a [Token], text: &'a str) -> Option<Parser<'a>> {
    Some(Parser {
        tokens,
        text,
        at: 0,
        previous: tokens.first()?.span,
        virtual_token: None,
        errors: Vec::new(),
        depth: 0,
        record_header: false,
        has_staging: false,
        highlighting: None,
        os: None,
        features: None,
        shader_backend: None,
        target_name: None,
        environment: TargetKind::Hosted,
        firmware: None,
        target_gate_depth: 0,
        inactive: Vec::new(),
        capacity_uses: Vec::new(),
        local_imports: Vec::new(),
        authored_scoped_imports: None,
        track_captures: text.contains("threaded"),
        capture_types: Vec::new(),
        import_scopes: Vec::new(),
        local_bindings: Vec::new(),
        import_ranges: Vec::new(),
    })
}

pub fn parse_expression(file: usize, text: &str) -> (Option<Expr>, Vec<Diagnostic>) {
    fragment(file, text, |p| p.expr_context(false))
}

pub(crate) fn parse_staged_expression(
    file: usize,
    text: &str,
) -> (Option<Expr>, Vec<Diagnostic>, Vec<CapacityUse>) {
    fragment_range_with_capacity_uses(file, text, 0, text.len(), |p| p.expr_context(false))
}

pub fn parse_type(file: usize, text: &str) -> (Option<Type>, Vec<Diagnostic>) {
    fragment(file, text, |p| p.ty())
}

pub fn parse_expression_list(file: usize, text: &str) -> (Option<Vec<Expr>>, Vec<Diagnostic>) {
    fragment(file, text, |p| {
        p.list(TokenKind::Eof, "the end of the argument list", |p| {
            p.expr(0)
        })
    })
}

pub fn parse_expression_range(
    file: usize,
    text: &str,
    start: usize,
    end: usize,
) -> (Option<Expr>, Vec<Diagnostic>) {
    fragment_range(file, text, start, end, |p| p.expr_context(false))
}

pub fn parse_call_arguments_range(
    file: usize,
    text: &str,
    start: usize,
    end: usize,
) -> (Option<Vec<Expr>>, Vec<Diagnostic>) {
    fragment_range(file, text, start, end, |p| {
        p.list(TokenKind::Eof, "the end of the argument list", |p| {
            p.expr(0)
        })
    })
}

pub(crate) fn parse_staged_call_arguments_range(
    file: usize, text: &str, start: usize, end: usize,
    imports: Vec<BTreeMap<String, (String, Span)>>,
) -> (Option<Vec<Expr>>, Vec<Diagnostic>) {
    fragment_range(file, text, start, end, |p| {
        p.import_scopes = imports;
        p.list(TokenKind::Eof, "the end of the argument list", |p| p.expr(0))
    })
}

fn fragment<T>(
    file: usize,
    text: &str,
    parse: impl FnOnce(&mut Parser<'_>) -> Parse<T>,
) -> (Option<T>, Vec<Diagnostic>) {
    fragment_range(file, text, 0, text.len(), parse)
}

fn fragment_range<T>(
    file: usize,
    text: &str,
    start: usize,
    end: usize,
    parse: impl FnOnce(&mut Parser<'_>) -> Parse<T>,
) -> (Option<T>, Vec<Diagnostic>) {
    let (value, errors, _) = fragment_range_with_capacity_uses(file, text, start, end, parse);
    (value, errors)
}

fn fragment_range_with_capacity_uses<T>(
    file: usize,
    text: &str,
    start: usize,
    end: usize,
    parse: impl FnOnce(&mut Parser<'_>) -> Parse<T>,
) -> (Option<T>, Vec<Diagnostic>, Vec<CapacityUse>) {
    let Some(source) = text.get(start..end) else {
        return (
            None,
            vec![Diagnostic::error(
                "HUE-P001",
                "Invalid source range for syntax fragment",
                Span::new(file, start.min(text.len()), start.min(text.len())),
            )],
            Vec::new(),
        );
    };
    let (mut tokens, mut errors) = lex(file, source);
    for span in tokens
        .iter_mut()
        .map(|token| &mut token.span)
        .chain(errors.iter_mut().map(|diagnostic| &mut diagnostic.span))
    {
        span.start += start;
        span.end += start;
    }
    let mut parser = parser(&tokens, text).expect("lexer always emits EOF");
    let parsed = parse(&mut parser).and_then(|value| {
        parser.expect(TokenKind::Eof, "the end of the syntax fragment")?;
        Ok(value)
    });
    errors.extend(parser.errors);
    let value = if errors.is_empty() { parsed.ok() } else { None };
    (value, errors, parser.capacity_uses)
}

type Parse<T> = Result<T, ()>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FunctionContext {
    Free,
    Ffi { abi: FfiAbi, trusted: bool },
    Trait,
    Provider,
    Impl,
}

impl FunctionContext {
    fn is_ffi(self) -> bool {
        matches!(self, Self::Ffi { .. })
    }
}

#[derive(Clone, Copy)]
enum TargetSelector<'a> { Os(SourceOs), Environment(TargetKind), Firmware(FirmwareTarget), Custom(&'a str) }

struct Parser<'a> {
    tokens: &'a [Token],
    text: &'a str,
    at: usize,
    previous: Span,
    virtual_token: Option<Token>,
    errors: Vec<Diagnostic>,
    depth: usize,
    // A lone shorthand field would otherwise consume a block header's body.
    record_header: bool,
    has_staging: bool,
    highlighting: Option<Highlighting>,
    os: Option<SourceOs>,
    features: Option<&'a BTreeSet<String>>,
    shader_backend: Option<&'static str>,
    target_name: Option<&'a str>,
    environment: TargetKind,
    firmware: Option<FirmwareTarget>,
    target_gate_depth: usize,
    inactive: Vec<Span>,
    capacity_uses: Vec<CapacityUse>,
    // Synthetic imports and lifted workers share the same rollback checkpoints.
    local_imports: Vec<Item>,
    // Metadata-only original spellings; emit only entries surviving parser rollback.
    authored_scoped_imports: Option<BTreeMap<(usize,usize), (Vec<String>, Option<String>)>>,
    track_captures: bool,
    capture_types: Vec<(String, Option<Type>)>,
    import_scopes: Vec<BTreeMap<String, (String, Span)>>,
    local_bindings: Vec<(String, Span)>,
    import_ranges: Vec<(String, Span)>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Token {
        self.virtual_token.unwrap_or_else(|| {
            self.tokens.get(self.at).copied().unwrap_or(Token {
                kind: TokenKind::Eof,
                span: Span {
                    start: self.text.len(),
                    end: self.text.len(),
                    ..self.previous
                },
            })
        })
    }

    fn at(&self, expected: TokenKind) -> bool {
        self.peek().kind == expected
    }

    fn bump(&mut self) -> Token {
        let token = self.peek();
        if self.virtual_token.take().is_none() && self.at < self.tokens.len() {
            self.at += 1;
        }
        self.previous = token.span;
        token
    }

    fn eat(&mut self, expected: TokenKind) -> bool {
        if self.at(expected) {
            self.bump();
            return true;
        }
        false
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.errors
            .push(Diagnostic::error("HUE-P001", message, span));
    }

    fn expect(&mut self, kind: TokenKind, spelling: &str) -> Parse<Token> {
        let found = self.peek();
        if found.kind == kind {
            return Ok(self.bump());
        }
        if found.kind != TokenKind::Invalid {
            self.error(found.span, format!("Expected {spelling}"));
        }
        Err(())
    }

    fn finish(&self, start: Span) -> Span {
        start.join(self.previous)
    }

    fn mark(&mut self, span: Span, kind: HighlightKind) {
        if let Some(highlighting) = &mut self.highlighting {
            highlighting.roles.insert(span.start, kind);
        }
    }

    fn bump_as(&mut self, kind: HighlightKind) -> Token {
        let token = self.bump();
        self.mark(token.span, kind);
        token
    }

    fn name_as(&mut self, kind: HighlightKind) -> Parse<String> {
        let name = self.name()?;
        self.mark(self.previous, kind);
        Ok(name)
    }

    fn highlight_local(&mut self, name: &str, span: Span) {
        self.local_bindings.push((name.to_owned(), span));
        if let Some(highlighting) = &mut self.highlighting {
            highlighting
                .locals
                .entry(name.to_owned())
                .or_default()
                .push(span);
        }
    }

    fn name(&mut self) -> Parse<String> {
        let token = self.expect(TokenKind::Ident, "an identifier")?;
        Ok(self.text[token.span.start..token.span.end].to_owned())
    }

    fn path(&mut self) -> Parse<Vec<String>> {
        self.path_prefix(false)
    }

    fn path_prefix(&mut self, stop_at_type_args: bool) -> Parse<Vec<String>> {
        let mut path = vec![self.name()?];
        while self.at(TokenKind::PathSep)
            && !(stop_at_type_args && self.next(1) == Some(TokenKind::Lt))
        {
            self.mark(self.previous, HighlightKind::Namespace);
            self.bump();
            path.push(self.path_member(&path)?);
        }
        if let Some((alias, _)) = self.import_scopes.iter().rev().find_map(|scope| scope.get(&path[0])) {
            path[0] = alias.clone();
        }
        Ok(path)
    }

    fn path_member(&mut self, path: &[String]) -> Parse<String> {
        if path == ["Option"] && self.eat(TokenKind::None) {
            Ok("None".into())
        } else {
            self.name()
        }
    }

    fn trait_method_path(&mut self, trait_path: Vec<String>) -> Parse<ExprKind> {
        use TokenKind::*;
        self.expect(Lt, "`<` before trait arguments")?;
        if self.direct_mixed_arguments() {
            return self.mixed_argument_path(trait_path);
        }
        if self.direct_value_arguments() {
            return self.value_argument_path(trait_path);
        }
        if self.at(Integer) {
            return self.capacity_constructor_path(trait_path);
        }
        if self.at(Gt) {
            self.error(self.peek().span, "Expected a trait type argument");
            return Err(());
        }
        let arguments = self.list(Gt, "`>` after trait arguments", Self::ty)?;
        // A plain explicit type-qualified call has no nested selector.
        if self.at(LParen) || self.at(At) {
            return Ok(ExprKind::MixedValuePath{
                path:trait_path,types:arguments,arguments:Vec::new(),member:Option::None,method_types:Vec::new(),
            });
        }
        self.expect(PathSep, "`::` before the trait method selector")?;
        let first = self.name()?;
        let selector = self.previous;
        let (target, method) = if self.at(PathSep)
            && !self.tokens.get(self.at+1).is_some_and(|token|token.kind==Lt)
        {
            self.eat(PathSep);
            self.mark(selector, HighlightKind::Type);
            (Some(first), self.name_as(HighlightKind::Method)?)
        } else {
            self.mark(selector, HighlightKind::Method);
            (Option::None, first)
        };
        let method_types=self.associated_method_types()?;
        Ok(ExprKind::TraitMethodPath(TraitMethodPath {
            trait_path,
            arguments,
            target,
            method,
            method_types,
        }))
    }

    fn associated_method_types(&mut self)->Parse<Vec<Type>>{
        use TokenKind::*;
        if !self.eat(PathSep){return Ok(Vec::new());}
        self.expect(Lt,"`<` before associated method arguments")?;
        if self.at(Gt){self.error(self.peek().span,"Expected an associated method type argument");return Err(());}
        self.list(Gt,"`>` after associated method arguments",Self::ty)
    }

    // A top-level semicolon is the unambiguous separator between type
    // arguments and compile-time integer value arguments. A nested record or
    // array type may contain its own semicolon and does not select this form.
    fn direct_mixed_arguments(&self) -> bool {
        use TokenKind::*;
        let (mut angles,mut brackets,mut parens)=(0usize,0usize,0usize);
        for token in self.tokens.iter().skip(self.at).take(512) {
            match token.kind {
                Lt => angles+=1,
                Gt if angles>0 => angles-=1,
                Gt if brackets==0 && parens==0 => return false,
                LBracket=>brackets+=1,RBracket if brackets>0=>brackets-=1,
                LParen=>parens+=1,RParen if parens>0=>parens-=1,
                Semi if angles==0 && brackets==0 && parens==0=>return true,
                LBrace|RBrace=>return false,
                _=>{},
            }
        }
        false
    }

    fn mixed_argument_path(&mut self,mut path:Vec<String>)->Parse<ExprKind> {
        use TokenKind::*;
        let span=self.peek().span;
        let mut types=Vec::new();
        loop {
            types.push(self.ty()?);
            if types.len()>8 {self.error(span,"A specialization accepts at most eight explicit types");return Err(());}
            if !self.eat(Comma){break;}
        }
        self.expect(Semi,"`;` before compile-time value arguments")?;
        let mut arguments=Vec::new();
        loop {
            arguments.push(self.expr(8)?);
            if arguments.len()>8 {self.error(span,"A specialization accepts at most eight compile-time values");return Err(());}
            if !self.eat(Comma)||self.at(Gt){break;}
        }
        self.type_gt()?;
        if let Ok(values)=arguments.iter().map(|e|computed_extent_with(e,&[])).collect::<Result<Vec<_>,_>>() {
            self.capacity_uses.push(CapacityUse{path:path.clone(),values:values.clone(),span});
            path.push(value_member(&values));
            arguments.clear();
            // Type/value-qualified record-associated call. Preserve the
            // materialized capacity in the receiver path, not the method's
            // type argument list.
            if self.eat(PathSep) {
                let method=self.name_as(HighlightKind::Method)?;
                let method_types=self.associated_method_types()?;
                return Ok(ExprKind::TraitMethodPath(TraitMethodPath{
                    trait_path:path,arguments:types,target:Option::None,method,method_types,
                }));
            }
        }
        let member=if self.eat(PathSep){
            Some(self.name_as(HighlightKind::Method)?)
        }else{Option::None};
        let method_types=if member.is_some(){self.associated_method_types()?}else{Vec::new()};
        Ok(ExprKind::MixedValuePath{path,types,arguments,member,method_types})
    }

    /// A direct value call has arithmetic tokens and a closing > followed
    /// by a call. Trait method selection continues to require ::method.
    fn direct_value_arguments(&self) -> bool {
        use TokenKind::*;
        let mut parens = 0usize;
        for (i, t) in self.tokens.iter().enumerate().skip(self.at).take(512) {
            match t.kind {
                LParen => parens += 1,
                RParen if parens > 0 => parens -= 1,
                Gt if parens == 0 => {
                    return self.tokens.get(i + 1).is_some_and(|t| {
                        t.kind == LParen
                            || (t.kind == At
                                && self.tokens.get(i + 2).is_some_and(|n| n.kind == LParen))
                    });
                }
                Ident if crate::traits::is_named_concrete(&self.text[t.span.start..t.span.end]) => return false,
                Integer | Ident | Plus | Minus | Star | Slash | Percent | Comma => {}
                _ => return false,
            }
        }
        false
    }

    fn value_argument_path(&mut self, mut path: Vec<String>) -> Parse<ExprKind> {
        use TokenKind::*;
        let span = self.peek().span;
        let mut arguments = Vec::new();
        loop {
            // Comparisons bind less tightly than arithmetic. In this context
            // the closing > belongs to the value argument list.
            arguments.push(self.expr(8)?);
            if arguments.len() > 8 {
                self.error(
                    span,
                    "A specialization accepts at most eight compile-time values",
                );
                return Err(());
            }
            if !self.eat(Comma) || self.at(Gt) {
                break;
            }
        }
        self.type_gt()?;
        let values = arguments
            .iter()
            .map(|e| computed_extent_with(e, &[]))
            .collect::<Result<Vec<_>, _>>();
        match values {
            Ok(values) => {
                path.push(value_member(&values));
                self.capacity_uses.push(CapacityUse {
                    path: path[..path.len() - 1].to_vec(),
                    values,
                    span,
                });
                Ok(ExprKind::Path(path))
            }
            Err(_) => Ok(ExprKind::ValuePath { path, arguments }),
        }
    }

    fn capacity_constructor_path(&mut self, path: Vec<String>) -> Parse<ExprKind> {
        let mut path = self.capacity_path(path)?;
        if self.eat(TokenKind::PathSep) {
            path.push(self.name_as(HighlightKind::Method)?);
        }
        Ok(ExprKind::Path(path))
    }

    fn target_property_query(&mut self,name:&str,span:Span)->Parse<ExprKind>{
        use TokenKind::*;
        self.expect(LParen,"target query argument list")?;
        let query=if name=="target_hosted"{
            LayoutQuery::TargetHosted
        }else{
            if !self.at(Text){self.error(self.peek().span,"target query needs a literal string");return Err(());}
            let ExprKind::Text(value)=self.literal()? else {unreachable!()};
            match name {
                "target_os" if matches!(value.as_str(),"windows"|"linux"|"macos"|"none")=>LayoutQuery::TargetOs(value),
                "target_arch" if matches!(value.as_str(),"x86_64"|"aarch64")=>LayoutQuery::TargetArch(value),
                "target_abi" if matches!(value.as_str(),"win64"|"sysv64"|"aapcs64"|"apple_arm64")=>LayoutQuery::TargetAbi(value),
                "target_feature" if crate::target::valid_feature_name(&value)=>LayoutQuery::TargetFeature(value),
                "target_shader_backend" if matches!(value.as_str(),"vulkan"|"d3d12"|"metal")=>LayoutQuery::TargetShaderBackend(value),
                _=>{self.error(span,"invalid target query name for this property");return Err(());}
            }
        };
        self.expect(RParen,"closing target query")?;
        // Target predicates share the typed intrinsic node, with no user type
        // operand. Unit is a neutral concrete marker for the existing visitor.
        Ok(ExprKind::Layout(query,Box::new(Type{kind:TypeKind::Unit,span})))
    }

    fn layout_query(&mut self, name: &str) -> Parse<ExprKind> {
        use TokenKind::*;
        self.expect(Lt, "`<` before the layout type")?;
        let ty = self.ty()?;
        let other = if matches!(name, "same_type" | "field_is" | "array_element_is" | "simd_lane_is") {
            self.expect(Comma, "`,` before the comparison type")?;
            Some(Box::new(self.ty()?))
        } else { std::option::Option::None };
        self.expect(Gt, "`>` after the layout type")?;
        self.expect(LParen, "`(` after the layout type")?;
        let query = match name {
            "size_of" => LayoutQuery::Size,
            "align_of" => LayoutQuery::Align,
            "field_count" => LayoutQuery::FieldCount,
            "is_copy" => LayoutQuery::IsCopy,
            "needs_drop" => LayoutQuery::NeedsDrop,
            "has_native_layout" => LayoutQuery::HasNativeLayout,
            "same_type" => LayoutQuery::SameType(other.expect("parsed comparison type")),
            "implements" => LayoutQuery::Implements(Box::new(self.ty()?)),
            "is_array" => LayoutQuery::IsArray,
            "array_len" => LayoutQuery::ArrayLen,
            "array_element_is" => LayoutQuery::ArrayElementIs(other.expect("parsed comparison type")),
            "is_simd" => LayoutQuery::IsSimd,
            "is_simd_mask" => LayoutQuery::IsSimdMask,
            "simd_lanes" => LayoutQuery::SimdLanes,
            "simd_lane_is" => LayoutQuery::SimdLaneIs(other.expect("parsed comparison type")),
            "is_integer" => LayoutQuery::IsInteger,
            "is_signed_integer" => LayoutQuery::IsSignedInteger,
            "is_float" => LayoutQuery::IsFloat,
            "field_is" => {
                let field = self.peek().span;
                LayoutQuery::FieldIs(self.name()?, field, other.expect("parsed comparison type"))
            }
            "has_field" => {
                let field = self.peek().span;
                LayoutQuery::HasField(self.name()?, field)
            }
            _ => {
                let field = self.peek().span;
                LayoutQuery::Offset(self.name()?, field)
            }
        };
        self.expect(RParen, "`)` after the layout query")?;
        Ok(ExprKind::Layout(query, Box::new(ty)))
    }

    fn integer(&mut self) -> Parse<u128> {
        let token = self.expect(TokenKind::Integer, "an integer literal")?;
        let digits = &self.text.as_bytes()[token.span.start..token.span.end];
        let value = digits
            .iter()
            .filter(|&&b| b != b'_')
            .try_fold(0_u128, |value, &b| {
                value.checked_mul(10)?.checked_add(u128::from(b - b'0'))
            });
        value.ok_or_else(|| {
            self.error(
                token.span,
                "Integer literal exceeds the supported 128-bit literal range",
            );
        })
    }

    fn floating(&mut self) -> Parse<ExprKind> {
        let token = self.expect(TokenKind::Float, "a floating-point literal")?;
        let source = self.text[token.span.start..token.span.end].replace('_', "");
        let (Ok(single), Ok(double)) = (source.parse::<f32>(), source.parse::<f64>()) else {
            self.error(token.span, "Expected a valid finite floating-point literal");
            return Err(());
        };
        // The contextual type may have a larger exponent than binary64.
        // Keep the decimal spelling so narrow and binary128 formats round
        // exactly once; ordinary f32/f64 overflow is diagnosed in sema.
        Ok(ExprKind::Float {
            single: single.to_bits(),
            double: double.to_bits(),
            decimal: source,
        })
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        if self.depth >= MAX_NESTING {
            self.error(
                self.peek().span,
                "Syntax nesting exceeds the supported limit",
            );
            return Err(());
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn next(&self, offset: usize) -> Option<TokenKind> {
        self.tokens.get(self.at + offset).map(|token| token.kind)
    }

    fn legacy_metadata(&mut self, name: &str, span: Span) {
        let old = &self.text[span.start..span.end];
        let replacement = if let Some(open) = old.find('[')
            && let Some(close) = old.rfind(']')
            && close > open
            && !old.starts_with("[#")
        {
            let args = old[open+1..close].trim();
            if args.is_empty() { format!("#[{name}]") }
            else if (name=="target" || name=="feature") && args.contains(": {") {
                let (selector, body) = args.split_once(": {").unwrap();
                format!("#[{name}({})] {{{body}", selector.trim())
            } else {
                format!("#[{name}({args})]")
            }
        } else if name == "forward" { "#[forward]".into() }
        else { format!("#[{name}(arguments)]") };
        let mut d = Diagnostic::error("HUE-P001",
            format!("'{name}' is a compiler directive or declaration attribute, not a macro invocation"), span);
        d.help.push(format!("Write {replacement} instead. Macro invocations use #name[arguments]."));
        self.errors.push(d);
    }

    fn legacy_metadata_here(&mut self) {
        let start=self.peek().span;
        let name_at=self.attribute_name_offset();
        let token=self.tokens.get(self.at+name_at).copied().unwrap_or(self.peek());
        let name=self.text[token.span.start..token.span.end].to_owned();
        let mut end=token.span;
        let mut depth=0usize;
        let open=if self.at(TokenKind::LBracket){Some(self.at)}
            else if self.next(name_at+1)==Some(TokenKind::LBracket){Some(self.at+name_at+1)}
            else{None};
        if let Some(open)=open {
            for t in &self.tokens[open..] {
                match t.kind {
                    TokenKind::LBracket=>depth+=1,
                    TokenKind::RBracket=>{
                        depth=depth.saturating_sub(1);
                        if depth==0 {end=t.span;break;}
                    }
                    TokenKind::Eof=>break,
                    _=>{}
                }
            }
        }
        self.legacy_metadata(&name,start.join(end));
    }

    fn directive_start(&self) -> bool {
        use TokenKind::*;
        (self.modern_attribute_start()
            && self.next(3) == Some(LParen)
            && matches!(self.next(2), Some(Ident | Requires | Ensures | Assert | Invariant))
            && !self.next_name_is(2,Word::AssertEq)
            && !self.next_name_is(2,Word::AssertNe))
            || (self.at(LBracket)
            && self.next(1) == Some(Hash)
            && (self.next(3) == Some(Colon)
                || matches!(self.next(2), Some(Requires | Ensures | Assert | Invariant))))
            || (self.at(Hash)
                && self.next(2) == Some(LBracket)
                && (matches!(self.next(1), Some(Requires | Ensures | Invariant))
                    || self.next_name_is(1, Word::Allocator)
                    || self.next_name_is(1, Word::Check)
                    || self.next_name_is(1, Word::Trust)
                    || self.next_name_is(1, Word::Unchecked)
                    || self.next_name_is(1, Word::Target)
                    || self.next_name_is(1, Word::Asset)
                    || self.next_name_is(1, Word::Icon)))
    }

    fn proof_assertion_start(&self) -> bool {
        self.at(TokenKind::Hash)
            && (self.next(1) == Some(TokenKind::Assert)
                || self.proof_comparison_operator().is_some())
    }

    fn proof_comparison_operator(&self) -> Option<BinOp> {
        let offset=self.attribute_name_offset();
        if self.next(offset) != Some(TokenKind::Ident)
            || !matches!(self.next(offset+1), Some(TokenKind::LParen | TokenKind::LBracket))
        {
            return None;
        }
        let token = self.tokens.get(self.at + offset)?;
        let name = &self.text[token.span.start..token.span.end];
        if name == Word::AssertEq.spelling() {
            Some(BinOp::Eq)
        } else if name == Word::AssertNe.spelling() {
            Some(BinOp::Ne)
        } else {
            None
        }
    }

    fn directive(&mut self) -> Parse<Directive> {
        use TokenKind::*;
        let start = self.peek().span;
        if !self.modern_attribute_start() {
            self.legacy_metadata_here();
        }
        let legacy = self.eat(LBracket);
        self.expect(Hash, "`#` before directive name")?;
        let modern = !legacy && self.eat(LBracket);
        let token = self.peek();
        if !matches!(token.kind, Ident | Requires | Ensures | Assert | Invariant) {
            self.error(token.span, "Expected a directive name");
            return Err(());
        }
        self.bump_as(if modern { HighlightKind::Directive } else { HighlightKind::Keyword });
        let name = self.text[token.span.start..token.span.end].to_owned();
        if modern {
            self.expect(LParen, "`(` after bracketed directive name")?;
        } else if !legacy {
            self.expect(LBracket, "`[` after directive name")?;
        }
        let wrapped = !modern && self.eat(Colon);
        if legacy && !wrapped {
            self.expect(Colon, "`:` after directive name")?;
        }
        let argument = if wrapped
            && matches!(
                name.as_str(),
                "assert" | "requires" | "ensures" | "invariant"
            )
            && self.at(LBrace)
            && self.next(1) == Some(Let)
        {
            let block = self.block()?;
            Expr {
                span: block.span,
                kind: ExprKind::Block(block),
            }
        } else if wrapped {
            self.expect(LBrace, "`{` before directive argument")?;
            let argument = self.expr(0)?;
            self.expect(RBrace, "`}` after directive argument")?;
            argument
        } else {
            self.expr(0)?
        };
        if modern { self.expect(RParen, "`)` after directive argument")?; }
        self.expect(RBracket, "`]` after directive")?;
        if name == "ensures" {
            self.highlight_postcondition(&argument);
        }
        Ok(Directive {
            name,
            argument,
            span: self.finish(start),
        })
    }

    fn contracts(&mut self, first: Directive) -> Parse<(Vec<Expr>, Vec<Expr>)> {
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        let mut directive = first;
        loop {
            match directive.name.as_str() {
                "requires" => requires.push(directive.argument),
                "ensures" => ensures.push(directive.argument),
                _ => {
                    self.error(
                        directive.span,
                        "Only `requires` and `ensures` may prefix a function",
                    );
                    return Err(());
                }
            }
            if !self.directive_start() {
                return Ok((requires, ensures));
            }
            directive = self.directive()?;
        }
    }

    fn lookahead_kind(&self, distance: usize) -> Option<TokenKind> {
        self.tokens.get(self.at + distance).map(|token| token.kind)
    }

    fn item_start(&self) -> bool {
        use TokenKind::*;
        match self.peek().kind {
            Fn | Syscall | Use | Trait | Impl | Macro | Struct => true,
            Ident => {
                self.contract_start()
                    || self.spec_start()
                    || self.async_start()
                    || (self.next_name_is(0, Word::Pkg) || self.next_name_is(0, Word::Pub))
                        && self.next(1).is_some_and(|kind| {
                            matches!(kind, Fn | At | Struct | Use | Trait | Impl | Macro | Ident)
                        })
                    || self.ffi_start()
                    || self.trusted_c_start(LBrace)
                    || (self.next_name_is(0, Word::Static)
                        || self.next_name_is(0, Word::Const)
                        || self.next_name_is(0, Word::Type)
                        || self.next_name_is(0, Word::Enum)
                        || self.next_name_is(0, Word::Provider))
                        && matches!(self.next(1), Some(Ident | Mut))
            }
            At => self.lookahead_kind(1) == Some(Fn),
            _ => false,
        }
    }

    fn block_item_start(&self) -> bool {
        !self.at(TokenKind::Use) && !(self.contract_start() && self.next_name_is(1, Word::Implies)
            || self.next_name_is(1, Word::Is)
                && self.next(2) == Some(TokenKind::Ident)
                && self.next(3) == Some(TokenKind::PathSep)
            || self.next_name_is(0, Word::Ffi) && self.next(1) == Some(TokenKind::LBrace))
            && self.item_start()
    }

    fn target_selector(&self) -> Option<TargetSelector<'a>> {
        use TokenKind::*;
        if !self.directive_start() || !self.next_name_is(self.attribute_name_offset(), Word::Target)
        {
            return Option::None;
        }
        // Keep legacy [#target: { Windows }] and #target[: { Windows }].
        let offset = if self.modern_attribute_start() { 4 } else if self.next(3) == Some(Colon) && self.next(4) == Some(LBrace) {
            5
        } else {
            3
        };
        let span = self.tokens.get(self.at + offset)?.span;
        Self::target_name_selector(&self.text[span.start..span.end])
    }

    fn target_name_selector(name: &'a str) -> Option<TargetSelector<'a>> {
        match name {
            "Windows" => Some(TargetSelector::Os(SourceOs::Windows)),
            "Linux" => Some(TargetSelector::Os(SourceOs::Linux)),
            "MacOS" | "macOS" => Some(TargetSelector::Os(SourceOs::Macos)),
            "Hosted" => Some(TargetSelector::Environment(TargetKind::Hosted)),
            "Freestanding" => Some(TargetSelector::Environment(TargetKind::Freestanding)),
            "X86_64Qemu" => Some(TargetSelector::Firmware(FirmwareTarget::X86_64Qemu)),
            // Named custom targets use PascalCase identifiers, not arbitrary
            // environment text. Inactive SDK source can still be parsed on
            // hosts where its manifest is deliberately unavailable.
            name if name.len() <= 64 && name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => Some(TargetSelector::Custom(name)),
            _ => Option::None,
        }
    }

    fn selector_active(&self, selector: Option<TargetSelector<'_>>) -> bool {
        self.os.is_none() || selector.is_some_and(|target| match target {
            TargetSelector::Os(os) => Some(os)==self.os,
            TargetSelector::Environment(environment) => environment == self.environment,
            TargetSelector::Firmware(firmware) => self.firmware == Some(firmware),
            TargetSelector::Custom(name) => self.target_name==Some(name),
        })
    }

    /// The opening parenthesis is already consumed. All names in a
    /// target list are ORed, while nested selector blocks intersect.
    fn projected_target_list(&mut self) -> Parse<bool> {
        use TokenKind::*;
        let mut selected = false;
        let mut names = BTreeSet::new();
        loop {
            let token = self.expect(Ident, "a target identifier")?;
            let name = &self.text[token.span.start..token.span.end];
            let Some(selector) = Self::target_name_selector(name) else {
                self.error(token.span, "expected Windows, Linux, MacOS, Hosted, Freestanding, X86_64Qemu or a PascalCase named target");
                return Err(());
            };
            if !names.insert(name) {
                self.error(token.span, "duplicate target in selector list");
                return Err(());
            }
            selected |= self.selector_active(Some(selector));
            if !self.eat(Comma) { break; }
        }
        self.expect(RParen, "`)` after target list")?;
        self.expect(RBracket, "`]` after target selector")?;
        Ok(selected)
    }

    /// Accept a declaration or an OS-restricted list in the same containing
    /// scope. Always parse inactive syntax. Truncating the list at the outer
    /// boundary makes nested conditions intersect rather than override.
    fn targeted<T>(
        &mut self,
        out: &mut Vec<T>,
        declaration: impl Fn(&mut Self) -> Parse<T> + Copy,
    ) -> Parse<()> {
        use TokenKind::*;
        let modern = self.modern_attribute_start();
        let feature = self.at(Hash) && self.next_name_is(self.attribute_name_offset(), Word::Feature);
        let host = self.target_selector();
        if !modern && (feature || host.is_some() && self.next(4)==Some(Colon)) {
            self.legacy_metadata_here();
        }
        if !feature && host.is_none() {
            if self.at(Hash)
                && self.next_name_is(1, Word::Target)
                && self.next(2) == Some(LBracket)
                && self.next(3) == Some(Ident)
                && self.next(4) == Some(Colon)
            {
                self.error(
                    self.tokens[self.at + 3].span,
                    "Target blocks require Windows, Linux, MacOS, or a PascalCase custom target name",
                );
                return Err(());
            }
            out.push(declaration(self)?);
            return Ok(());
        }
        let start = self.peek().span;
        let checkpoint = (
            out.len(),
            self.inactive.len(),
            self.has_staging,
            self.capacity_uses.len(),
            self.local_imports.len(),
            self.import_ranges.len(),
            self.local_bindings.len(),
        );
        let mut grouped = !modern && self.at(Hash) && self.next(4) == Some(Colon);
        let selected = if feature {
            self.bump();
            if modern { self.expect(LBracket, "`[` before feature name")?; }
            self.bump_as(if modern { HighlightKind::Directive } else { HighlightKind::Keyword });
            self.expect(if modern { LParen } else { LBracket }, "feature arguments")?;
            let negate = self.eat(Bang);
            let token = self.expect(Ident, "a feature identifier")?;
            let name = &self.text[token.span.start..token.span.end];
            if !crate::target::valid_feature_name(name) {
                self.error(
                    token.span,
                    "Expected a lowercase ASCII feature identifier (at most 64 bytes)",
                );
                return Err(());
            }
            let enabled = self
                .features
                .is_some_and(|features| features.contains(name));
            if modern {
                self.expect(RParen, "`)` after feature name")?;
                self.expect(RBracket, "`]` after feature selector")?;
                grouped = self.eat(LBrace);
            } else {
                grouped = self.eat(Colon);
                if grouped {
                    self.expect(LBrace, "`{` before feature declarations")?;
                } else {
                    self.expect(RBracket, "`]` after feature selector")?;
                }
            }
            self.os.is_none() || enabled != negate
        } else if grouped {
            self.bump();
            self.bump_as(HighlightKind::Keyword);
            self.expect(LBracket, "`[` after #target")?;
            self.bump_as(HighlightKind::Type);
            self.expect(Colon, "`:` after target OS")?;
            self.expect(LBrace, "`{` before target declarations")?;
            self.selector_active(host)
        } else if modern {
            self.bump();
            self.expect(LBracket, "`[` before target selector")?;
            self.bump_as(HighlightKind::Directive);
            self.expect(LParen, "`(` before target list")?;
            let chosen = self.projected_target_list()?;
            grouped = self.eat(LBrace);
            chosen
        } else {
            let directive = self.directive()?;
            if !matches!(&directive.argument.kind, ExprKind::Path(path) if path.len() == 1) {
                self.error(directive.span, "Expected a single target identifier");
                return Err(());
            }
            if modern { grouped = self.eat(LBrace); }
            self.selector_active(host)
        };
        let prior_gate = self.target_gate_depth;
        self.target_gate_depth += usize::from(!feature && host.is_some());
        let parsed = self.nested(|p| {
            if p.at(Eof) || p.at(RBrace) {
                p.error(
                    start,
                    "Expected a declaration or method after the target or feature selector",
                );
                return Err(());
            }
            if grouped {
                while !p.at(RBrace) && !p.at(Eof) {
                    p.targeted(out, declaration)?;
                }
                p.expect(RBrace, "`}` after target declarations")?;
                if !modern { p.expect(RBracket, "`]` after target block")?; }
            } else {
                if p.target_selector().is_some() || p.at(Hash) && p.next_name_is(p.attribute_name_offset(), Word::Feature) {
                    p.error(
                        p.peek().span,
                        "Use one selector per declaration; nest selectors inside a target or feature block",
                    );
                    return Err(());
                }
                out.push(declaration(p)?);
            }
            Ok(())
        });
        self.target_gate_depth = prior_gate;
        parsed?;
        if !selected {
            out.truncate(checkpoint.0);
            self.inactive.truncate(checkpoint.1);
            self.inactive.push(self.finish(start));
            self.has_staging = checkpoint.2;
            self.capacity_uses.truncate(checkpoint.3);
            self.local_imports.truncate(checkpoint.4);
            self.import_ranges.truncate(checkpoint.5);
            self.local_bindings.truncate(checkpoint.6);
        }
        Ok(())
    }

    fn module_item(&mut self) -> Parse<Item> {
        let item = self.item()?;
        if self.depth > 0 && matches!(item.kind, ItemKind::Directive(_)) {
            // Only native link inputs may vary by root target. The same
            // projection already removes inactive declarations before
            // resolution; the resolver retains root-only and duplicate
            // link checks. Feature gates and all other project directives
            // keep their existing restriction.
            let target_only_link = self.target_gate_depth == self.depth
                && matches!(&item.kind, ItemKind::Directive(d) if d.name == "link");
            if !target_only_link {
                self.error(
                    item.span,
                    "Only '#link' may appear inside root target selectors; other project directives must stay outside target and feature selectors",
                );
                return Err(());
            }
        }
        Ok(item)
    }

    fn module(&mut self) -> Module {
        use TokenKind::*;
        let mut items = Vec::new();
        while !self.at(Eof) {
            let before = self.at;
            match self.targeted(&mut items, Self::module_item) {
                Ok(()) => {}
                Err(()) => {
                    if self.at == before && !self.at(LBrace) {
                        self.bump();
                    }
                    let mut braces = 0;
                    loop {
                        match self.peek().kind {
                            Eof => break,
                            RBrace if braces == 0 => break,
                            Semi if braces == 0 => {
                                self.bump();
                                break;
                            }
                            LBrace => braces += 1,
                            RBrace => braces -= 1,
                            _ if braces == 0 && (self.item_start() || self.attribute_start()) => {
                                break;
                            }
                            _ => {}
                        }
                        self.bump();
                    }
                }
            }
        }
        // A local binding and an import with the same spelling in overlapping
        // lexical ranges is ambiguous in Hue; diagnose rather than silently
        // changing a value reference into an imported function or type.
        for (name, span) in self.import_ranges.clone() {
            if self.local_bindings.iter().any(|(binding, range)| binding == &name && range.file == span.file && range.start < span.end && span.start < range.end) {
                self.error(span, format!("Scoped import `{name}` conflicts with a local binding; alias the import"));
            }
        }
        items.append(&mut self.local_imports);
        Module { items }
    }

    fn item(&mut self) -> Parse<Item> {
        use TokenKind::*;
        let start = self.peek().span;
        if self.at(Hash) && self.next_name_is(self.attribute_name_offset(), Word::AssertFail) {
            self.error(start, "#[assert_fail(...)] is only allowed in a hue test file");
            return Err(());
        }
        let mut contracts = (Vec::new(), Vec::new());
        let mut attributes = Vec::new();
        let mut c_layout = false;
        let mut minimum_align = Option::None;
        let mut foreign_trust = Option::None;
        let mut invariants = Vec::new();
        while self.attribute_start() {
            let name = self.attribute_name_offset();
            if self.next_name_is(name, Word::Serialize) && self.next(name + 1) != Some(PathSep) {
                let attribute = self.attribute()?;
                self.error(
                    attribute.span,
                    "#[serialize(...)] must precede a record field",
                );
                return Err(());
            }
            if self
                .next(name)
                .is_some_and(|kind| matches!(kind, Requires | Ensures | Assert | Invariant))
                || self.next_name_is(name, Word::Target)
                || self.next_name_is(name, Word::Asset)
                || self.next_name_is(name, Word::Icon)
                || self.next_name_is(name, Word::Allocator)
                || self.next_name_is(name, Word::CAbi)
                || self.next_name_is(name, Word::IncludeSource)
                || self.next_name_is(name, Word::CInclude)
                || self.next_name_is(name, Word::CLibraryPath)
                || self.next_name_is(name, Word::CDefine)
                || self.next_name_is(name, Word::Abi)
                || self.next_name_is(name, Word::Layout)
                || self.next_name_is(name, Word::Align)
                || self.next_name_is(name, Word::Link)
                || self.next_name_is(name, Word::Trust)
            {
                let directive = self.directive()?;
                match directive.name.as_str() {
                    "requires" => contracts.0.push(directive.argument),
                    "ensures" => contracts.1.push(directive.argument),
                    "abi" | "layout" => {
                        if c_layout
                            || !matches!(&directive.argument.kind, ExprKind::Path(path) if path.as_slice() == ["C"])
                        {
                            self.error(directive.span, "Expected one #[abi(C)] on a struct");
                            return Err(());
                        }
                        c_layout = true;
                    }
                    "align" => match directive.argument.kind {
                        ExprKind::Int(n @ (1 | 2 | 4 | 8 | 16)) if minimum_align.is_none() => {
                            minimum_align = Some(n as u8);
                        }
                        _ => {
                            self.error(
                                directive.span,
                                "Expected one alignment literal of 1, 2, 4, 8, or 16 bytes",
                            );
                            return Err(());
                        }
                    },
                    "trust" => {
                        if foreign_trust.is_some() {
                            self.error(
                                directive.span,
                                "Use one trust directive per foreign declaration",
                            );
                            return Err(());
                        }
                        foreign_trust = Some(directive);
                    }
                    "invariant" => invariants.push(directive.argument),
                    "assert" => {
                        self.error(
                            directive.span,
                            "This verification directive belongs in a function body",
                        );
                        return Err(());
                    }
                    _ if attributes.is_empty()
                        && invariants.is_empty()
                        && !c_layout
                        && minimum_align.is_none()
                        && foreign_trust.is_none()
                        && contracts.0.is_empty()
                        && contracts.1.is_empty() =>
                    {
                        return Ok(Item {
                            visibility: Visibility::Private,
                            span: directive.span,
                            kind: ItemKind::Directive(directive),
                        });
                    }
                    _ => {
                        self.error(
                            directive.span,
                            "Project directives cannot carry attributes or contracts",
                        );
                        return Err(());
                    }
                }
            } else {
                let modern = self.modern_attribute_start();
                let attribute = self.attribute()?;
                // A single brace group inside #Name[...] is a standalone
                // declaration-block invocation, not an attribute on the next item.
                if !modern && attributes.is_empty() && invariants.is_empty() && !c_layout
                    && minimum_align.is_none() && foreign_trust.is_none()
                    && contracts.0.is_empty() && contracts.1.is_empty()
                    && matches!(attribute.arguments.as_deref(),
                        Some([TokenTree::Group { delimiter: Delimiter::Brace, .. }]))
                {
                    self.has_staging = true;
                    return Ok(Item { visibility: Visibility::Private, span: attribute.span,
                        kind: ItemKind::DeclarationMacro(attribute) });
                }
                if !modern {
                    self.legacy_metadata(&attribute.path.join("::"),attribute.span);
                }
                attributes.push(attribute);
            }
        }
        let visibility = self.visibility();
        if !invariants.is_empty() && !self.at(Struct) {
            self.error(start, "A type invariant must immediately precede a struct");
            return Err(());
        }
        if (c_layout || minimum_align.is_some()) && !self.at(Struct) {
            self.error(
                start,
                "A representation directive must precede a struct declaration",
            );
            return Err(());
        }
        if c_layout && minimum_align.is_some() {
            self.error(
                start,
                "Explicit alignment is currently available on Hue-layout structs",
            );
            return Err(());
        }
        if let Some(trust) = &foreign_trust
            && !self.ffi_start()
        {
            self.error(trust.span, "Put a trust directive on an FFI import");
            return Err(());
        }
        if !(contracts.0.is_empty() && contracts.1.is_empty())
            && !matches!(self.peek().kind, Fn | At)
            && !self.contract_start()
            && !self.spec_start()
            && !self.async_start()
            && !self.ffi_start()
        {
            self.error(
                start,
                "Contract directives must immediately precede a function declaration",
            );
            return Err(());
        }
        let kind = match self.peek().kind {
            Fn | At => {
                ItemKind::Function(self.function(contracts, FunctionContext::Free)?.function)
            }
            Ident if self.contract_start() || self.spec_start() || self.async_start() => {
                ItemKind::Function(self.function(contracts, FunctionContext::Free)?.function)
            }
            Ident if self.ffi_start() => {
                let trusted = self.next_name_is(0, Word::Trusted);
                if trusted {
                    self.bump_as(HighlightKind::Modifier);
                }
                self.bump_as(HighlightKind::Keyword);
                let export = self.next_name_is(0, Word::Export);
                if export {
                    self.bump_as(HighlightKind::Modifier);
                }
                let library = if self.next_name_is(0, Word::From) {
                    self.bump_as(HighlightKind::Keyword);
                    Some(self.ffi_text("a quoted library name after `from`")?)
                } else {
                    Option::None
                };
                if self.at(LBrace) || library.is_some() {
                    if !visibility.is_private()
                        || export
                        || !attributes.is_empty()
                        || foreign_trust.is_some()
                        || !contracts.0.is_empty()
                        || !contracts.1.is_empty()
                    {
                        self.error(start, "Put visibility, attributes and contracts on individual FFI declarations");
                        return Err(());
                    }
                    ItemKind::Ffi(self.ffi_block(library, trusted)?)
                } else {
                    ItemKind::Function(self.ffi_function(
                        contracts,
                        FfiAbi::C,
                        trusted,
                        foreign_trust,
                        export,
                    )?)
                }
            }
            Ident if self.trusted_c_start(LBrace) => {
                if !visibility.is_private() || !attributes.is_empty() {
                    self.error(
                        start,
                        "File-scope C blocks do not take Hue attributes or visibility",
                    );
                    return Err(());
                }
                self.bump_as(HighlightKind::Modifier);
                self.bump_as(HighlightKind::Type);
                ItemKind::CSource(self.c_source()?)
            }
            Macro => {
                self.bump();
                if self.eat(Fn) {
                    ItemKind::MacroFunction(self.procedural_macro()?)
                } else {
                    ItemKind::Macro(self.macro_decl()?)
                }
            }
            Struct => {
                let mut declaration = self.struct_decl()?;
                declaration.invariants = invariants;
                declaration.c_layout = c_layout;
                declaration.minimum_align = minimum_align;
                ItemKind::Struct(declaration)
            }
            Ident if self.next_name_is(0, Word::Enum) => ItemKind::Enum(self.enum_decl()?),
            Ident if self.next_name_is(0, Word::Type) => {
                self.bump_as(HighlightKind::Keyword);
                let name = self.name_as(HighlightKind::Type)?;
                self.expect(Eq, "`=` before the aliased type")?;
                let ty = self.ty()?;
                self.expect(Semi, "`;` after the type alias")?;
                ItemKind::TypeAlias { name, ty }
            }
            Ident if self.next_name_is(0, Word::Static) || self.next_name_is(0, Word::Const) => {
                let constant = self.next_name_is(0, Word::Const);
                self.bump_as(HighlightKind::Keyword);
                let mutable = !constant && self.eat(Mut);
                let name = self.name_as(if constant {
                    HighlightKind::Constant
                } else {
                    HighlightKind::Variable
                })?;
                self.expect(Colon, "`:` before a static storage type")?;
                let ty = self.ty()?;
                self.expect(Eq, "`=` before the static initializer")?;
                let initial = self.expr(0)?;
                self.expect(Semi, "`;` after the static initializer")?;
                ItemKind::Static(StaticDecl {
                    name,
                    constant,
                    mutable,
                    ty,
                    initial,
                })
            }
            Syscall => {
                self.error(start, "`syscall` is reserved for raw kernel interfaces");
                return Err(());
            }
            Ident if self.next_name_is(0, Word::Provider) => {
                self.bump_as(HighlightKind::Keyword);
                let name = self.name_as(HighlightKind::Type)?;
                self.expect(LBrace, "`{` before provider signatures")?;
                ItemKind::Provider(ProviderDecl { name, methods: self.methods(FunctionContext::Provider)? })
            }
            Trait => ItemKind::Trait(self.trait_decl()?),
            Impl => self.impl_decl()?,
            Use if self.next(1) == Some(Impl) => {
                self.bump();
                self.bump();
                if !visibility.is_private() {
                    self.error(start, "Implementation selections are local to the module. Remove the visibility modifier from `use impl`.");
                    return Err(());
                }
                let (trait_ty, target) = self.impl_header()?;
                self.expect(Semi, "`;` after implementation selection")?;
                ItemKind::UseImpl { trait_ty, target }
            }
            Use if self.next_name_is(1, Word::C) && self.next(2) == Some(Text) => {
                if !visibility.is_private() || !attributes.is_empty() {
                    self.error(start, "C imports do not take Hue attributes or visibility");
                    return Err(());
                }
                self.bump();
                self.bump_as(HighlightKind::Type);
                let span = self.peek().span;
                let ExprKind::Text(path) = self.literal()? else {
                    unreachable!("quoted C import")
                };
                self.expect(Semi, "`;` after C import")?;
                ItemKind::CImport { path, span }
            }
            Use => {
                self.bump();
                let mut imports = Vec::new();
                self.use_tree(Vec::new(), visibility, &mut imports)?;
                self.expect(Semi, "`;` after import")?;
                if imports.len() == 1 && attributes.is_empty() {
                    return Ok(imports.pop().unwrap());
                }
                ItemKind::UseGroup(imports)
            }
            kind => {
                if kind != Invalid {
                    self.error(
                        self.peek().span,
                        "Expected a function, type, contract, macro, trait, implementation, import, or project directive",
                    );
                }
                return Err(());
            }
        };
        let item = Item {
            visibility,
            kind,
            span: self.finish(start),
        };
        if attributes.is_empty() {
            return Ok(item);
        }
        let span = item.span;
        Ok(Item {
            visibility,
            span,
            kind: ItemKind::Attributed {
                attributes,
                item: Box::new(item),
            },
        })
    }

    fn visibility(&mut self) -> Visibility {
        if self.next_name_is(0, Word::Pub) {
            self.bump_as(HighlightKind::Modifier);
            Visibility::Export
        } else if self.next_name_is(0, Word::Pkg)
            && self.next(1) != Some(TokenKind::PathSep)
            && self.next(1) != Some(TokenKind::Colon)
        {
            self.bump_as(HighlightKind::Modifier);
            Visibility::Package
        } else {
            Visibility::Private
        }
    }

    fn use_tree(
        &mut self,
        mut path: Vec<String>,
        visibility: Visibility,
        imports: &mut Vec<Item>,
    ) -> Parse<()> {
        use TokenKind::*;
        let start = self.peek().span;
        loop {
            if self.eat(LBrace) {
                if self.at(RBrace) {
                    self.error(
                        self.peek().span,
                        "An import group must contain at least one item",
                    );
                    return Err(());
                }
                loop {
                    self.nested(|p| p.use_tree(path.clone(), visibility, imports))?;
                    if !self.eat(Comma) || self.at(RBrace) {
                        break;
                    }
                }
                self.expect(RBrace, "`}` after import group")?;
                return Ok(());
            }
            let glob = self.eat(Star);
            let name = if glob { "*".into() } else { self.name()? };
            // A grouped `self` imports its enclosing path.
            if name != "self" || path.is_empty() || self.at(PathSep) {
                path.push(name);
            }
            if !glob && self.at(PathSep) {
                self.mark(self.previous, HighlightKind::Namespace);
                self.bump();
                continue;
            }
            let alias = if self.eat(As) {
                Some(self.name()?)
            } else {
                Option::None
            };
            if glob && alias.is_some() {
                self.error(start, "A glob import cannot have an alias");
                return Err(());
            }
            imports.push(Item {
                visibility,
                kind: ItemKind::Use { path, alias },
                span: self.finish(start),
            });
            return Ok(());
        }
    }

    fn modern_attribute_start(&self) -> bool {
        self.at(TokenKind::Hash) && self.next(1) == Some(TokenKind::LBracket)
    }

    fn attribute_start(&self) -> bool {
        use TokenKind::*;
        self.modern_attribute_start() || (self.at(LBracket) && self.next(1) == Some(Hash))
            || (self.at(Hash) && {
                let mut offset = 1;
                while self.next(offset + 1) == Some(PathSep) {
                    offset += 2;
                }
                matches!(
                    self.next(offset),
                    Some(Ident | Requires | Ensures | Assert | Invariant)
                ) && self.next(offset + 1) == Some(LBracket)
            })
    }

    fn attribute_name_offset(&self) -> usize {
        if self.at(TokenKind::Hash) && !self.modern_attribute_start() { 1 } else { 2 }
    }

    fn next_name_is(&self, offset: usize, name: Word) -> bool {
        self.tokens.get(self.at + offset).is_some_and(|token| {
            token.kind == TokenKind::Ident
                && &self.text[token.span.start..token.span.end] == name.spelling()
        })
    }

    fn attribute(&mut self) -> Parse<Attribute> {
        use TokenKind::*;
        let start = self.peek().span;
        let legacy = self.eat(LBracket);
        self.expect(Hash, "`#` before attribute name")?;
        let modern = !legacy && self.eat(LBracket);
        let path = self.path()?;
        self.mark(self.previous, if modern { HighlightKind::Directive } else { HighlightKind::Macro });
        let arguments = if modern {
            let arguments = if self.at(LParen) {
                Some(self.token_group(Delimiter::Parenthesis)?)
            } else { Option::None };
            self.expect(RBracket, "`]` after attribute")?;
            arguments.filter(|args| !args.is_empty())
        } else if legacy {
            let arguments = if self.eat(Colon) {
                Some(self.token_group(Delimiter::Brace)?)
            } else {
                Option::None
            };
            self.expect(RBracket, "`]` after attribute")?;
            arguments
        } else if self.next(1) == Some(Colon) {
            self.expect(LBracket, "`[` after attribute name")?;
            self.expect(Colon, "`:` before attribute block")?;
            let arguments = self.token_group(Delimiter::Brace)?;
            self.expect(RBracket, "`]` after attribute")?;
            Some(arguments)
        } else {
            let arguments = self.token_group(Delimiter::Bracket)?;
            (!arguments.is_empty()).then_some(arguments)
        };
        Ok(Attribute {
            path,
            arguments,
            span: self.finish(start),
        })
    }

    fn macro_decl(&mut self) -> Parse<MacroDecl> {
        use TokenKind::*;
        let name = self.name_as(HighlightKind::Macro)?;
        self.expect(LBrace, "`{` before macro arms")?;
        let mut arms = Vec::new();
        while !(self.at(RBrace) || self.at(Eof)) {
            let start = self.peek().span;
            let pattern = self.token_group(Delimiter::Parenthesis)?;
            self.expect(FatArrow, "`=>` after macro pattern")?;
            let template = self.token_group(Delimiter::Brace)?;
            arms.push(MacroArm {
                pattern,
                template,
                span: self.finish(start),
            });
            if !self.eat(Comma) {
                self.eat(Semi);
            }
        }
        self.expect(RBrace, "`}` after macro arms")?;
        if arms.is_empty() {
            self.error(self.previous, "A declarative macro needs at least one arm");
            return Err(());
        }
        Ok(MacroDecl { name, arms })
    }

    fn procedural_macro(&mut self) -> Parse<ProceduralMacro> {
        use TokenKind::*;
        let name = self.name_as(HighlightKind::Macro)?;
        self.expect(LParen, "`(` after macro function name")?;
        let params = self.list(RParen, "`)` after macro parameters", |p| {
            let start = p.peek().span;
            let name = p.name_as(HighlightKind::Parameter)?;
            p.expect(Colon, "`:` after macro parameter name")?;
            let variadic = p.eat(Ellipsis);
            let ty = p.ty()?;
            Ok(SyntaxParam {
                name,
                variadic,
                ty,
                span: p.finish(start),
            })
        })?;
        if let Some(parameter) = params
            .iter()
            .take(params.len().saturating_sub(1))
            .find(|parameter| parameter.variadic)
        {
            self.error(parameter.span, "A variadic macro parameter must be last");
            return Err(());
        }
        self.expect(Arrow, "`->` before the macro output type")?;
        let ret = self.ty()?;
        let body = self.block()?;
        for param in &params {
            self.highlight_local(&param.name, body.span);
        }
        Ok(ProceduralMacro {
            name,
            params,
            ret,
            body,
        })
    }

    fn struct_decl(&mut self) -> Parse<StructDecl> {
        use TokenKind::*;
        self.bump();
        let name = self.name_as(HighlightKind::Type)?;
        let (generics, capacity_param) = self.generic_parameters(true)?;
        self.expect(LBrace, "`{` before struct fields")?;
        let fields = self.list(RBrace, "`}` after struct fields", |p| {
            let mut serialization = Option::None;
            let mut default = Option::None;
            let mut forward = false;
            while p.attribute_start() || (p.at(Hash) && p.next_name_is(1, Word::Forward)) {
                let name = p.attribute_name_offset();
                if p.at(Hash) && p.next_name_is(name, Word::Forward) {
                    let start = p.peek().span;
                    if p.modern_attribute_start() {
                        let attribute = p.attribute()?;
                        if attribute.path.len() != 1 || attribute.arguments.is_some() {
                            p.error(attribute.span, "#[forward] is a marker without arguments");
                            return Err(());
                        }
                    } else {
                        p.legacy_metadata_here();
                        p.bump();
                        p.bump_as(HighlightKind::Directive);
                        if p.eat(LBracket){p.expect(RBracket,"empty old forward marker")?;}
                    }
                    if forward {
                        p.error(start, "A field accepts only one #forward marker");
                        return Err(());
                    }
                    forward = true;
                    continue;
                }
                if p.next_name_is(name, Word::Default) && p.next(name + 1) != Some(TokenKind::PathSep) {
                    let directive = p.directive()?;
                    if default.replace(directive.argument).is_some() {
                        p.error(directive.span, "A field accepts only one #[default(...)] setting");
                        return Err(());
                    }
                } else {
                    let setting = p.field_serialization()?;
                    if serialization.replace(setting).is_some() {
                        p.error(p.peek().span, "A field accepts only one #[serialize(...)] setting");
                        return Err(());
                    }
                }
            }
            let mut field = p.named_field(Visibility::Private)?;
            field.serialization = serialization;
            field.forward = forward;
            field.default = default;
            Ok(field)
        })?;
        Ok(StructDecl {
            name,
            invariants: Vec::new(),
            generics,
            capacity_param,
            c_layout: false,
            minimum_align: Option::None,
            fields,
        })
    }

    fn named_field(&mut self, default_visibility: Visibility) -> Parse<StructField> {
        let start = self.peek().span;
        let visibility = self.visibility();
        let name = self.name_as(HighlightKind::Property)?;
        self.expect(TokenKind::Colon, "`:` after field name")?;
        let ty = self.ty()?;
        Ok(StructField {
            visibility: if visibility.is_private() {
                default_visibility
            } else {
                visibility
            },
            name,
            ty,
            serialization: None,
            forward: false,
            default: None,
            span: self.finish(start),
        })
    }

    fn enum_decl(&mut self) -> Parse<EnumDecl> {
        self.bump_as(HighlightKind::Keyword);
        let name = self.name_as(HighlightKind::Type)?;
        let generics = self.generic_names()?;
        self.expect(TokenKind::LBrace, "`{` before enum variants")?;
        let variants = self.list(
            TokenKind::RBrace,
            "`}` after enum variants",
            Self::enum_variant,
        )?;
        Ok(EnumDecl {
            name,
            generics,
            variants,
        })
    }

    fn enum_variant(&mut self) -> Parse<EnumVariant> {
        use TokenKind::*;
        let start = self.peek().span;
        let visibility = self.visibility();
        let name = self.name_as(HighlightKind::EnumMember)?;
        let (form, fields) = if self.eat(LParen) {
            let mut position = 0;
            let fields = self.list(RParen, "`)` after variant payload", |p| {
                let start = p.peek().span;
                let ty = p.ty()?;
                let name = position.to_string();
                position += 1;
                Ok(StructField {
                    visibility: Visibility::Export,
                    name,
                    ty,
                    serialization: Option::None,
                    forward: false,
                    default: Option::None,
                    span: p.finish(start),
                })
            })?;
            (VariantForm::Tuple, fields)
        } else if self.eat(LBrace) {
            let fields = self.list(RBrace, "`}` after variant fields", |p| {
                p.named_field(Visibility::Export)
            })?;
            (VariantForm::Named, fields)
        } else {
            (VariantForm::Unit, Vec::new())
        };
        Ok(EnumVariant {
            name,
            visibility: (!visibility.is_private()).then_some(visibility),
            form,
            fields,
            span: self.finish(start),
        })
    }

    fn field_serialization(&mut self) -> Parse<FieldSerialization> {
        let name = self.attribute_name_offset();
        if !self.next_name_is(name, Word::Serialize)
            || self.next(name + 1) == Some(TokenKind::PathSep)
        {
            let attribute = self.attribute()?;
            self.error(
                attribute.span,
                "Record fields accept the #[serialize(...)] directive",
            );
            return Err(());
        }
        let Directive { argument, span, .. } = self.directive()?;
        match argument.kind {
            ExprKind::Path(path) if path.as_slice() == ["skip"] => {
                return Ok(FieldSerialization::Skip(span));
            }
            ExprKind::Call(callee, args, AllocationEffect::Free)
                if matches!(&callee.kind, ExprKind::Path(path) if path.as_slice() == ["rename"])
                    && args.len() == 1 =>
            {
                if let ExprKind::Text(name) = args.into_iter().next().unwrap().kind {
                    return Ok(FieldSerialization::Rename { name, span });
                }
            }
            _ => {}
        }
        self.error(
            argument.span,
            "Expected skip or rename with a string literal in #serialize[...]",
        );
        Err(())
    }

    fn quote_interpolations(
        &mut self,
        tokens: &[TokenTree],
        interpolations: &mut Vec<QuoteInterpolation>,
    ) -> Parse<()> {
        let mut remaining = tokens;
        while let Some((first, rest)) = remaining.split_first() {
            if let TokenTree::Token {
                kind: TokenKind::Dollar,
                span,
                ..
            } = first
            {
                let Some((
                    TokenTree::Group {
                        delimiter: Delimiter::Parenthesis,
                        span: group,
                        ..
                    },
                    next,
                )) = rest.split_first()
                else {
                    self.error(*span, "Quote interpolation needs '$(expression)'");
                    return Err(());
                };
                let (expression, errors) =
                    parse_expression_range(group.file, self.text, group.start + 1, group.end - 1);
                if !errors.is_empty() {
                    self.errors.extend(errors);
                    return Err(());
                }
                let Some(expression) = expression else {
                    return Err(());
                };
                interpolations.push(QuoteInterpolation {
                    span: span.join(*group),
                    expression,
                });
                remaining = next;
            } else {
                if let TokenTree::Group { children, .. } = first {
                    self.quote_interpolations(children, interpolations)?;
                }
                remaining = rest;
            }
        }
        Ok(())
    }

    fn token_group(&mut self, delimiter: Delimiter) -> Parse<Vec<TokenTree>> {
        use TokenKind::*;
        let (open, close, opening, closing) = match delimiter {
            Delimiter::Parenthesis => (
                LParen,
                RParen,
                "`(` to open token group",
                "`)` to close token group",
            ),
            Delimiter::Bracket => (
                LBracket,
                RBracket,
                "`[` to open token group",
                "`]` to close token group",
            ),
            Delimiter::Brace => (
                LBrace,
                RBrace,
                "`{` to open token group",
                "`}` to close token group",
            ),
        };
        self.expect(open, opening)?;
        self.nested(|p| {
            let mut children = Vec::new();
            while !matches!(p.peek().kind, RParen | RBracket | RBrace | Eof) {
                let start = p.peek().span;
                let delimiter = match p.peek().kind {
                    LParen => Some(Delimiter::Parenthesis),
                    LBracket => Some(Delimiter::Bracket),
                    LBrace => Some(Delimiter::Brace),
                    _ => Option::None,
                };
                let child = if let Some(delimiter) = delimiter {
                    let children = p.token_group(delimiter)?;
                    TokenTree::Group {
                        delimiter,
                        children,
                        span: p.finish(start),
                    }
                } else {
                    let token = p.bump();
                    if token.kind == Ident
                        && matches!(children.last(), Some(TokenTree::Token { kind: Dollar, .. }))
                    {
                        p.mark(token.span, HighlightKind::Parameter);
                    }
                    let text = p.text[token.span.start..token.span.end].to_owned();
                    TokenTree::Token {
                        kind: token.kind,
                        text,
                        span: token.span,
                    }
                };
                children.push(child);
            }
            p.expect(close, closing)?;
            Ok(children)
        })
    }

    fn trait_decl(&mut self) -> Parse<TraitDecl> {
        self.bump();
        let name = self.name_as(HighlightKind::Type)?;
        let mut input_parameters=Vec::new();
        if self.eat(TokenKind::Lt) {
            loop {
                let name=self.name_as(HighlightKind::Type)?;
                let bound=if self.eat(TokenKind::Colon){Some(self.trait_ty()?)}else{None};
                let default=if self.eat(TokenKind::Eq){Some(self.ty()?)}else{None};
                input_parameters.push(TraitParameter{name,bound,default});
                if !self.eat(TokenKind::Comma)||self.at(TokenKind::Gt)||self.at(TokenKind::Ge){break;}
            }
            self.type_gt()?;
        }
        let mut generics=input_parameters.iter().map(|parameter|parameter.name.clone()).collect::<Vec<_>>();
        let mut header_outputs = Vec::new();
        let mut associated_parameters=Vec::new();
        if self.eat(TokenKind::LBracket) {
            if self.at(TokenKind::RBracket) {
                self.error(self.peek().span, "An associated output list must declare at least one name");
                return Err(());
            }
            associated_parameters=self.list(TokenKind::RBracket,"`]` after associated output parameters",|p|{
                let name=p.name_as(HighlightKind::Type)?;
                let bound=if p.eat(TokenKind::Colon){Some(p.trait_ty()?)}else{None};
                let default=if p.eat(TokenKind::Eq){Some(p.ty()?)}else{None};
                Ok(TraitParameter{name,bound,default})
            })?;
            header_outputs=associated_parameters.iter().map(|parameter|parameter.name.clone()).collect();
            let distinct = header_outputs.iter().collect::<BTreeSet<_>>();
            if distinct.len()!=header_outputs.len() || header_outputs.len()>8 || header_outputs.iter().any(|name| name=="_" || name=="Self" || generics.contains(name)) {
                self.error(self.previous,"Associated output parameters must be distinct named types (at most eight)");
                return Err(());
            }
        }
        let where_predicates=self.where_predicates()?;
        self.expect(TokenKind::LBrace, "`{` before trait methods")?;
        // An associated type is a single implied argument of the concrete
        // trait, selected by its implementing type instead of its caller.
        let associated = if !header_outputs.is_empty() {
            if self.next_name_is(0, Word::Type) {
                self.error(self.peek().span, "Declare associated outputs in brackets or with legacy body type declarations, not both");
                return Err(());
            }
            generics.extend(header_outputs.iter().cloned());
            Some(header_outputs.remove(0))
        } else if self.next_name_is(0, Word::Type) {
            if !generics.is_empty() {
                self.error(
                    self.peek().span,
                    "Traits with an associated type take no other type parameters",
                );
                return Err(());
            }
            self.bump_as(HighlightKind::Keyword);
            let output = self.name_as(HighlightKind::Type)?;
            self.expect(TokenKind::Semi, "`;` after the associated type")?;
            generics.push(output.clone());
            Some(output)
        } else {
            None
        };
        let mut additional_associated = header_outputs;
        while associated.is_some() && self.next_name_is(0, Word::Type) {
            self.bump_as(HighlightKind::Keyword);
            let output = self.name_as(HighlightKind::Type)?;
            self.expect(TokenKind::Semi, "`;` after the associated type")?;
            if generics.contains(&output) || generics.len() >= 8 {
                self.error(self.peek().span, "duplicate or excessive associated type declarations");
                return Err(());
            }
            generics.push(output.clone());
            additional_associated.push(output);
        }
        let methods = self.methods(FunctionContext::Trait)?;
        Ok(TraitDecl {
            associated,
            additional_associated,
            associated_parameters,
            input_parameters,
            where_predicates,
            name,
            generics,
            methods,
        })
    }

    fn where_predicates(&mut self)->Parse<Vec<WherePredicate>>{
        let mut predicates=Vec::new();
        if self.next_name_is(0,Word::Where) {
            self.bump_as(HighlightKind::Keyword);
            loop {
                let subject=self.ty()?;
                self.expect(TokenKind::Colon,"`:` between where subject and its trait bound")?;
                let bound=self.trait_ty()?;
                predicates.push(WherePredicate{subject,bound});
                if predicates.len()>8{self.error(self.previous,"An implementation or trait accepts at most eight where predicates");return Err(());}
                if !self.eat(TokenKind::Comma)||self.at(TokenKind::LBrace){break;}
            }
        }
        Ok(predicates)
    }

    fn implementation_parameters(&mut self)->Parse<(Vec<TraitParameter>,Option<String>)>{
        use TokenKind::*;
        let mut parameters=Vec::new();
        if !self.eat(Lt){return Ok((parameters,Option::None));}
        while !self.at(Semi){
            let name=self.name()?;
            let bound=if self.eat(Colon){Some(self.trait_ty()?)}else{Option::None};
            let default=if self.eat(Eq){Some(self.ty()?)}else{Option::None};
            parameters.push(TraitParameter{name,bound,default});
            if !self.eat(Comma)||self.at(Gt)||self.at(Ge)||self.at(Semi){break;}
        }
        let capacity=if self.eat(Semi){
            let name=self.name()?;
            if parameters.iter().any(|param|param.name==name){self.error(self.previous,"A value parameter must have a distinct name");return Err(());}
            if self.eat(Comma)&&!self.at(Gt)&&!self.at(Ge){self.error(self.previous,"An implementation accepts at most one capacity parameter");return Err(());}
            Some(name)
        }else{Option::None};
        self.type_gt()?;
        Ok((parameters,capacity))
    }

    fn impl_decl(&mut self) -> Parse<ItemKind> {
        use TokenKind::*;
        self.bump();
        let start = self.peek().span;
        let (generic_parameters,capacity)=self.implementation_parameters()?;
        let generics=generic_parameters.iter().map(|parameter|parameter.name.clone()).collect::<Vec<_>>();
        let leading_type = self.trait_ty()?;
        if self.eat(For) {
            let target = self.ty()?;
            let where_predicates=self.where_predicates()?;
            self.expect(LBrace, "`{` before implementation methods")?;
            let associated = if self.next_name_is(0, Word::Type) {
                if matches!(&leading_type.kind, TypeKind::AssociatedRef {outputs,..} if !outputs.is_empty()) {
                    self.error(self.peek().span, "Specify associated outputs in the impl header or legacy body types, not both");
                    return Err(());
                }
                self.bump_as(HighlightKind::Keyword);
                let name = self.name_as(HighlightKind::Type)?;
                self.expect(Eq, "`=` before the associated type")?;
                let value = if self.at(Ident)
                    && &self.text[self.peek().span.start..self.peek().span.end] == "CLayout"
                    && self.next(1) == Some(LBrace)
                {
                    self.bump_as(HighlightKind::Type);
                    self.expect(LBrace, "`{` before C layout fields")?;
                    let fields = self.list(RBrace, "`}` after C layout fields", |p| {
                        p.named_field(Visibility::Export)
                    })?;
                    AssociatedValue::CLayout(fields)
                } else {
                    AssociatedValue::Type(self.ty()?)
                };
                self.expect(Semi, "`;` after the associated type definition")?;
                let mut additional = Vec::new();
                while self.next_name_is(0, Word::Type) {
                    self.bump_as(HighlightKind::Keyword);
                    let member = self.name_as(HighlightKind::Type)?;
                    self.expect(Eq, "`=` before the associated type")?;
                    let member_value = if self.at(Ident)
                        && &self.text[self.peek().span.start..self.peek().span.end] == "CLayout"
                        && self.next(1) == Some(LBrace)
                    {
                        self.bump_as(HighlightKind::Type);
                        self.expect(LBrace, "`{` before C layout fields")?;
                        AssociatedValue::CLayout(self.list(RBrace, "`}` after C layout fields", |p| p.named_field(Visibility::Export))?)
                    } else { AssociatedValue::Type(self.ty()?) };
                    self.expect(Semi, "`;` after the associated type definition")?;
                    if member == name || additional.iter().any(|(prior, _)| prior == &member) || additional.len() >= 7 {
                        self.error(self.peek().span, "duplicate or excessive associated type definitions");
                        return Err(());
                    }
                    additional.push((member, member_value));
                }
                Some(Box::new(AssociatedDef {
                    capacity: capacity.clone(),
                    name,
                    generics: generics.clone(),
                    value,
                    additional,
                }))
            } else {
                Option::None
            };
            let methods = self.methods(FunctionContext::Impl)?;
            return Ok(ItemKind::Impl(ImplDecl {
                plain_generics: if associated.is_none() { generics } else { Vec::new() },
                plain_capacity: if associated.is_none() { capacity } else { Option::None },
                associated,
                generic_parameters,
                where_predicates,
                trait_ty: leading_type,
                target,
                methods,
            }));
        }
        // Keep the existing inherent-implementation parameter subset.
        let mut trait_bound=Option::None;
        for (index,param) in generic_parameters.iter().enumerate(){
            if param.default.is_some(){self.error(start,"Inherent implementation generic defaults are not supported");return Err(());}
            if let Some(bound)=&param.bound {
                if matches!(&bound.kind,TypeKind::Named(path) if path.as_slice()==["Copy"]){continue;}
                if !matches!(&bound.kind,TypeKind::Named(_)|TypeKind::Generic(..)|TypeKind::AssociatedRef{..}){
                    self.error(bound.span,"Expected a trait path with optional type arguments");return Err(());
                }
                if index!=0||trait_bound.is_some(){self.error(bound.span,"An inherent interface bound must be first");return Err(());}
                trait_bound=Some(bound.clone());
            }
        }
        if self.next_name_is(0,Word::Where){self.error(start,"Where clauses on inherent implementations are not supported");return Err(());}
        self.expect(LBrace, "`{` before implementation methods")?;
        let (methods, native_bindings, unavailable_methods) = self.inherent_members()?;
        Ok(ItemKind::InherentImpl(InherentImplDecl {
            target_selected: self.target_gate_depth != 0,
            generics,
            trait_bound,
            capacity,
            target: leading_type,
            methods,
            native_bindings,
            unavailable_methods,
        }))
    }

    fn impl_header(&mut self) -> Parse<(Type, Type)> {
        if self.at(TokenKind::Lt) {
            self.error(self.peek().span, "Open generic impl headers are unsupported. Use concrete trait arguments and a concrete receiver type.");
            return Err(());
        }
        let trait_ty = self.trait_ty()?;
        self.expect(TokenKind::For, "`for` between trait and implementing type")?;
        let target = self.ty()?;
        Ok((trait_ty, target))
    }

    fn methods(&mut self, kind: FunctionContext) -> Parse<Vec<Method>> {
        use TokenKind::*;
        let mut methods = Vec::new();
        while !(self.at(RBrace) || self.at(Eof)) {
            self.targeted(&mut methods, |p| p.method(kind))?;
        }
        self.expect(RBrace, "`}` after methods")?;
        Ok(methods)
    }

    fn method(&mut self, kind: FunctionContext) -> Parse<Method> {
        let start = self.peek().span;
        let contracts = if self.directive_start() {
            let first = self.directive()?;
            self.contracts(first)?
        } else {
            (Vec::new(), Vec::new())
        };
        let modifier = self.next_name_is(0, Word::Pkg) || self.next_name_is(0, Word::Pub);
        let visibility = self.visibility();
        let mut method = self.function(contracts, kind)?;
        method.visibility = modifier.then_some(visibility);
        method.span = start.join(method.span);
        Ok(method)
    }

    fn inherent_members(&mut self) -> Parse<(Vec<Method>, Vec<ProviderMethodBinding>, Vec<ProviderUnavailableMethod>)> {
        use TokenKind::*;
        enum Member { Method(Method), Binding(ProviderMethodBinding), Unavailable(ProviderUnavailableMethod) }
        let mut members = Vec::new();
        while !(self.at(RBrace) || self.at(Eof)) {
            self.targeted(&mut members, |p| {
                if p.next_name_is(0,Word::Unavailable) {
                    let start=p.peek().span;
                    p.bump_as(HighlightKind::Keyword);
                    let name=p.name()?;
                    p.expect(Semi,"`;` after unavailable provider method")?;
                    return Ok(Member::Unavailable(ProviderUnavailableMethod{name,span:p.finish(start)}));
                }
                if !p.at(Use) {
                    let method=p.method(FunctionContext::Impl)?;
                    if method.function.permissions.as_ref().is_some_and(|clause|clause.entries.is_empty()) {
                        p.error(method.span,"An empty effects list requires a declared trait projection, not an inherent method");
                        return Err(());
                    }
                    return Ok(Member::Method(method));
                }
                let start=p.bump().span;
                let path=p.path()?;
                if !p.eat(As) {
                    p.error(start, "A provider method binding needs an explicit alias: use native::open as open;");
                    return Err(());
                }
                let name=p.name()?;
                p.expect(Semi, "`;` after provider method binding")?;
                Ok(Member::Binding(ProviderMethodBinding{path,name,span:p.finish(start)}))
            })?;
        }
        self.expect(RBrace, "`}` after methods")?;
        let mut methods=Vec::new();
        let mut native_bindings=Vec::new();
        let mut unavailable_methods=Vec::new();
        for member in members {
            match member {
                Member::Method(method)=>methods.push(method),
                Member::Binding(binding)=>native_bindings.push(binding),
                Member::Unavailable(method)=>unavailable_methods.push(method),
            }
        }
        Ok((methods,native_bindings,unavailable_methods))
    }

    fn generic_names(&mut self) -> Parse<Vec<String>> {
        self.generic_parameters(false).map(|(types, _)| types)
    }

    fn generic_parameters(&mut self, allow_capacity: bool) -> Parse<(Vec<String>, Option<String>)> {
        use TokenKind::*;
        if !self.eat(Lt) {
            return Ok((Vec::new(), Option::None));
        }
        let mut names = Vec::new();
        if !allow_capacity || !self.at(Semi) {
            names.push(self.name()?);
            while self.eat(Comma) {
                if self.at(Gt) || self.at(Ge) {
                    break;
                }
                names.push(self.name()?);
            }
        }
        let capacity = if allow_capacity && self.eat(Semi) {
            Some(self.name()?)
        } else {
            Option::None
        };
        self.type_gt()?;
        Ok((names, capacity))
    }

    fn function_generics(
        &mut self,
    ) -> Parse<(Vec<String>, Vec<String>, Option<Type>, Option<Type>, Vec<String>)> {
        use TokenKind::*;
        let mut names = Vec::new();
        let mut copy_bounds = Vec::new();
        let mut trait_bound = Option::None;
        let mut second_trait_bound = Option::None;
        let mut values = Vec::new();
        if self.eat(Lt) {
            while !self.at(Semi) {
                let name = self.name()?;
                if self.eat(Colon) {
                    let bound = self.trait_ty()?;
                    if matches!(&bound.kind, TypeKind::Named(path) if path == &["Copy"]) {
                        copy_bounds.push(name.clone());
                    } else if !matches!(bound.kind, TypeKind::Named(_) | TypeKind::Generic(..) | TypeKind::AssociatedRef { .. }) {
                        self.error(
                            bound.span,
                            "Expected a trait path with optional type arguments",
                        );
                        return Err(());
                    } else if names.is_empty() {
                        trait_bound = Some(bound);
                    } else if names.len()==1 && trait_bound.is_some() {
                        second_trait_bound=Some(bound);
                    } else {
                        self.error(bound.span,"An interface bound must be first, or second in a function with two independent interface bounds");
                        return Err(());
                    }
                }
                names.push(name);
                if !self.eat(Comma) || self.at(Gt) || self.at(Ge) || self.at(Semi) {
                    break;
                }
            }
            if self.eat(Semi) {
                loop {
                    let name = self.name()?;
                    if names.contains(&name) || values.contains(&name) {
                        self.error(self.previous, "A value parameter must have a distinct name");
                        return Err(());
                    }
                    values.push(name);
                    if values.len() > 8 {
                        self.error(
                            self.previous,
                            "A function accepts at most eight compile-time value parameters",
                        );
                        return Err(());
                    }
                    if !self.eat(Comma) || self.at(Gt) || self.at(Ge) {
                        break;
                    }
                }
            }
            self.type_gt()?;
        }
        Ok((names, copy_bounds, trait_bound, second_trait_bound, values))
    }

    fn ffi_block(&mut self, library: Option<String>, trusted: bool) -> Parse<Vec<Item>> {
        use TokenKind::*;
        self.expect(LBrace, "`{` before FFI declarations")?;
        let abi = if self.clause_start(Word::Abi) {
            let abi = self.ffi_abi()?;
            self.expect(Semi, "`;` after the FFI group ABI")?;
            abi
        } else {
            FfiAbi::C
        };
        let mut items = Vec::new();
        while !self.at(RBrace) && !self.at(Eof) {
            self.targeted(&mut items, |p| {
                let start = p.peek().span;
                let trust = if p.attribute_start()
                    && p.next_name_is(p.attribute_name_offset(), Word::Trust)
                {
                    Some(p.directive()?)
                } else {
                    Option::None
                };
                let visibility = p.visibility();
                let explicitly_trusted = p.next_name_is(0, Word::Trusted);
                if explicitly_trusted {
                    p.bump_as(HighlightKind::Modifier);
                }
                let mut declaration = p.ffi_function(
                    (Vec::new(), Vec::new()),
                    abi,
                    explicitly_trusted || trusted && trust.is_none(),
                    trust,
                    false,
                )?;
                if declaration.foreign.is_none() {
                    p.error(
                        declaration.header,
                        "An FFI group contains imported declarations only",
                    );
                    return Err(());
                }
                declaration.ffi.as_mut().expect("FFI group member").library = library.clone();
                Ok(Item {
                    visibility,
                    span: p.finish(start),
                    kind: ItemKind::Function(declaration),
                })
            })?;
        }
        self.expect(RBrace, "`}` after FFI declarations")?;
        Ok(items)
    }

    fn ffi_function(
        &mut self,
        contracts: (Vec<Expr>, Vec<Expr>),
        abi: FfiAbi,
        trusted: bool,
        trust: Option<Directive>,
        export: bool,
    ) -> Parse<Function> {
        let mut function = self
            .function(
                contracts,
                FunctionContext::Ffi {
                    abi,
                    trusted: trusted && !export,
                },
            )?
            .function;
        if let Some(foreign) = function.foreign.as_mut() {
            if export {
                self.error(
                    function.header,
                    "An FFI export requires a Hue function body",
                );
                return Err(());
            }
            if trust.is_some() && foreign.contract {
                self.error(function.header, "Use one trust form per FFI import");
                return Err(());
            }
            foreign.trust = trust;
        } else if trust.is_some() {
            self.error(function.header, "Trust directives apply to FFI imports");
            return Err(());
        }
        let ffi = function.ffi.as_mut().expect("FFI declaration");
        ffi.export = export;
        ffi.trusted_caller = trusted && export;
        Ok(function)
    }

    fn ffi_text(&mut self, expected: &str) -> Parse<String> {
        if !self.at(TokenKind::Text) {
            self.error(self.peek().span, format!("Expected {expected}"));
            return Err(());
        }
        let ExprKind::Text(value) = self.literal()? else {
            unreachable!("text token")
        };
        Ok(value)
    }

    fn ffi_abi(&mut self) -> Parse<FfiAbi> {
        self.bump_as(HighlightKind::Keyword); // abi
        self.bump(); // :
        if self.next_name_is(0, Word::C) {
            self.bump_as(HighlightKind::Type);
            Ok(FfiAbi::C)
        } else if self.next_name_is(0, Word::System) {
            self.bump_as(HighlightKind::Type);
            Ok(FfiAbi::System)
        } else {
            self.error(self.peek().span, "Expected ABI name `C` or `System`");
            Err(())
        }
    }

    fn contract_start(&self) -> bool {
        self.next_name_is(0, Word::Contract)
            && self.next(1) == Some(TokenKind::Ident)
            && matches!(self.next(2), Some(TokenKind::LParen | TokenKind::Lt))
    }

    fn spec_start(&self) -> bool {
        self.next_name_is(0, Word::Spec) && self.next(1) == Some(TokenKind::Fn)
    }

    fn async_start(&self) -> bool {
        use TokenKind::{At, Fn};
        self.next_name_is(0, Word::Async)
            && (self.next(1) == Some(Fn) || self.next(1) == Some(At) && self.next(2) == Some(Fn))
    }

    fn ffi_start(&self) -> bool {
        use TokenKind::*;
        let offset = usize::from(self.next_name_is(0, Word::Trusted));
        self.next_name_is(offset, Word::Ffi)
            && (matches!(self.next(offset + 1), Some(Fn | At | LBrace))
                || self.next_name_is(offset + 1, Word::From)
                || self.next_name_is(offset + 1, Word::Export))
    }

    fn trusted_c_start(&self, delimiter: TokenKind) -> bool {
        self.next(2) == Some(delimiter)
            && self.next_name_is(0, Word::Trusted)
            && self.next_name_is(1, Word::C)
    }

    fn clause_start(&self, name: Word) -> bool {
        self.next_name_is(0, name) && self.next(1) == Some(TokenKind::Colon)
    }

    fn clause_list(&mut self) -> Parse<Vec<Expr>> {
        use TokenKind::*;
        self.bump_as(HighlightKind::Keyword);
        self.expect(Colon, "`:` after proof clause name")?;
        self.expect(LBracket, "`[` before proof clauses")?;
        self.list(RBracket, "`]` after proof clauses", |p| p.expr_context(false))
    }

    fn effect_entries(&mut self) -> Parse<Vec<Expr>> {
        let entries = self.clause_list()?;
        if self.highlighting.is_some() {
            for entry in &entries {
                let target = match &entry.kind {
                    ExprKind::Call(target, _, _) => target,
                    _ => entry,
                };
                let ExprKind::Path(path) = &target.kind else {
                    continue;
                };
                let [name] = path.as_slice() else { continue };
                if matches!(
                    name.as_str(),
                    "Read"
                        | "Write"
                        | "Alloc"
                        | "Dealloc"
                        | "Call"
                        | "Spawn"
                        | "Start"
                        | "Acquire"
                        | "BorrowHandle"
                        | "Release"
                ) {
                    self.mark(target.span, HighlightKind::Keyword);
                }
            }
        }
        Ok(entries)
    }

    fn highlight_postcondition(&mut self, expr: &Expr) {
        if let Some(highlighting) = &mut self.highlighting {
            highlighting.postconditions.push(expr.span);
        }
    }

    fn postconditions(&mut self) -> Parse<Vec<Expr>> {
        let conditions = self.clause_list()?;
        for condition in &conditions {
            self.highlight_postcondition(condition);
        }
        Ok(conditions)
    }

    fn c_source(&mut self) -> Parse<CSource> {
        use TokenKind::*;
        self.expect(LBrace, "`{` before C source")?;
        let span = self.expect(CBody, "C source followed by `}`")?.span;
        self.expect(RBrace, "`}` after C source")?;
        Ok(CSource {
            text: self.text[span.start..span.end].to_owned(),
            span,
        })
    }

    fn inline_c(&mut self) -> Parse<InlineC> {
        use TokenKind::*;
        self.bump_as(HighlightKind::Modifier); // trusted
        self.bump_as(HighlightKind::Type); // C
        self.expect(LParen, "`(` before C captures")?;
        let mut names = std::collections::BTreeSet::new();
        let captures = self.list(RParen, "`)` after C captures", |p| {
            let name = p.name()?;
            if !names.insert(name.clone()) {
                p.error(
                    p.previous,
                    format!("C capture `{name}` is listed more than once"),
                );
                return Err(());
            }
            Ok(name)
        })?;
        let ret = if self.eat(Arrow) {
            Some(self.ty()?)
        } else {
            Option::None
        };
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        let mut permissions = Option::None;
        loop {
            if self.clause_start(Word::Req) {
                requires.extend(self.clause_list()?);
            } else if self.clause_start(Word::Ens) {
                ensures.extend(self.postconditions()?);
            } else if self.clause_start(Word::Effects) {
                let start = self.peek().span;
                let entries = self.effect_entries()?;
                let span = self.finish(start);
                if permissions.is_some() {
                    self.error(span, "A trusted C block accepts one effects list");
                    return Err(());
                }
                permissions = Some(PermissionClause { entries, span });
            } else {
                break;
            }
        }
        Ok(InlineC {
            captures,
            ret,
            requires,
            ensures,
            permissions,
            source: self.c_source()?,
        })
    }

    fn function(
        &mut self,
        (mut requires, mut ensures): (Vec<Expr>, Vec<Expr>),
        kind: FunctionContext,
    ) -> Parse<Method> {
        use TokenKind::*;
        let start = self.peek().span;
        let is_contract = self.contract_start();
        let is_spec = self.spec_start();
        let proof = is_contract || is_spec;
        let mut async_contract = self.async_start().then(|| {
            Box::new(AsyncContract {
                suspend: Vec::new(),
                cancel: Vec::new(),
            })
        });
        if async_contract.is_some() {
            if kind != FunctionContext::Free {
                self.error(start, "Only ordinary Hue functions can be async");
                return Err(());
            }
            self.bump_as(HighlightKind::Modifier);
        }
        if proof && kind.is_ffi() {
            self.error(start, "Pure declarations cannot be foreign");
            return Err(());
        }
        if proof {
            self.bump_as(HighlightKind::Keyword);
        }
        let (mut ffi, trusted) = match kind {
            FunctionContext::Ffi { abi, trusted } => (
                Some(FfiInterface {
                    abi,
                    ..FfiInterface::default()
                }),
                trusted,
            ),
            _ => (Option::None, false),
        };
        let allocation = AllocationEffect::from_marker(!proof && self.eat(At));
        if !is_contract {
            self.expect(Fn, "`fn` to declare a function")?;
        }
        let name = self.name_as(
            if matches!(kind, FunctionContext::Trait | FunctionContext::Provider | FunctionContext::Impl) {
                HighlightKind::Method
            } else {
                HighlightKind::Function
            },
        )?;
        let (generics, copy_generics, trait_bound, second_trait_bound, value_params) = self.function_generics()?;
        if let Some(bound)=&second_trait_bound {
            if kind!=FunctionContext::Free || proof || async_contract.is_some() || ffi.is_some()
                || generics.len()!=2 || !copy_generics.is_empty() || !value_params.is_empty() || generics[0]==generics[1] {
                self.error(bound.span,"Two independent interface bounds require exactly two distinct type parameters on an ordinary synchronous function");return Err(());
            }
        }
        if !value_params.is_empty()
            && (kind != FunctionContext::Free
                || proof
                || async_contract.is_some()
                || trait_bound.is_some())
        {
            self.error(self.previous, "Value parameters currently require an ordinary synchronous function with optional Copy type parameters");
            return Err(());
        }
        if (!matches!(kind, FunctionContext::Free | FunctionContext::Trait | FunctionContext::Impl)
            || kind!=FunctionContext::Free && (proof || async_contract.is_some()))
            && let Some(bound) = &trait_bound
        {
            self.error(
                bound.span,
                "Trait bounds are supported on ordinary functions",
            );
            return Err(());
        }
        self.expect(LParen, "`(` after function name")?;
        let params = self.list(RParen, "`)` after parameters", |p| p.param(kind))?;
        if params
            .iter()
            .any(|param| value_params.contains(&param.name))
        {
            self.error(
                self.previous,
                "A parameter cannot shadow a compile-time value parameter",
            );
            return Err(());
        }
        if proof && let Some(parameter) = params.iter().find(|parameter| parameter.mutable) {
            self.error(parameter.span, "Proof parameter bindings cannot be mutable");
            return Err(());
        }
        if matches!(kind, FunctionContext::Trait | FunctionContext::Provider | FunctionContext::Impl)
            && let Some(receiver) = params.iter().skip(1).find(|param| param.name == "self")
        {
            self.error(receiver.span, "A receiver must be the first parameter");
            return Err(());
        }
        let mut ret = if self.eat(Arrow) {
            if is_contract {
                self.error(
                    self.previous,
                    "A contract's result follows from its body. Omit `->`.",
                );
                return Err(());
            }
            Some(self.ty()?)
        } else {
            Option::None
        };
        if is_spec && ret.is_none() {
            self.error(self.peek().span, "A `spec fn` must declare its return type");
            return Err(());
        }
        let header = self.finish(start);
        let mut permissions = Option::None;
        let mut cost = Option::None;
        let mut abi_configured = false;
        let mut runtime_requirements = Vec::new();
        loop {
            if ffi.is_some() && self.clause_start(Word::Abi) {
                if abi_configured {
                    self.error(self.peek().span, "A function accepts one ABI clause");
                    return Err(());
                }
                abi_configured = true;
                ffi.as_mut().expect("FFI function").abi = self.ffi_abi()?;
            } else if ffi.is_some() && self.clause_start(Word::Symbol) {
                let descriptor = ffi.as_mut().expect("FFI function");
                if descriptor.symbol.is_some() {
                    self.error(self.peek().span, "A function accepts one symbol clause");
                    return Err(());
                }
                self.bump_as(HighlightKind::Keyword);
                self.bump();
                descriptor.symbol = Some(self.ffi_text("a quoted native symbol name")?);
            } else if ffi.is_some() && self.peek().kind==Ident && self.next(1)==Some(Colon)
                && &self.text[self.peek().span.start..self.peek().span.end]=="thread_copy"
            {
                let descriptor=ffi.as_mut().expect("FFI function");
                if !trusted || descriptor.thread_copy.is_some() {
                    self.error(self.peek().span,"thread_copy is one trusted FFI dispatch metadata clause");
                    return Err(());
                }
                self.bump_as(HighlightKind::Keyword);
                self.bump();
                descriptor.thread_copy=Some(self.ffi_text("a quoted private native copy dispatch symbol")?);
            } else if self.clause_start(Word::Req) {
                let clauses = self.clause_list()?;
                if self.eat(Else) {
                    if proof || kind != FunctionContext::Free || async_contract.is_some() {
                        self.error(self.previous, "A runtime requirement fallback needs an ordinary synchronous Hue function");
                        return Err(());
                    }
                    let mut clauses = clauses.into_iter();
                    let Some(first) = clauses.next() else {
                        self.error(
                            self.previous,
                            "A runtime requirement needs at least one condition",
                        );
                        return Err(());
                    };
                    let condition = clauses.fold(first, |left, right| Expr {
                        span: left.span.join(right.span),
                        kind: ExprKind::Binary(BinOp::And, Box::new(left), Box::new(right)),
                    });
                    let fallback = if self.peek().kind == Ident
                        && &self.text[self.peek().span.start..self.peek().span.end] == "panic"
                    {
                        let span = self.bump_as(HighlightKind::Keyword).span;
                        Block {
                            stmts: vec![Stmt {
                                kind: StmtKind::RequirementFailed,
                                span,
                            }],
                            tail: Option::None,
                            span,
                        }
                    } else {
                        self.block()?
                    };
                    runtime_requirements.push((condition, fallback));
                } else {
                    requires.extend(clauses);
                }
            } else if self.clause_start(Word::Ens) {
                ensures.extend(self.postconditions()?);
            } else if self.clause_start(Word::Inv)
                || self.next_name_is(0, Word::Inv)
                    && self.next_name_is(1, Word::Cancel)
                    && self.next(2) == Some(Colon)
            {
                let Some(contract) = &mut async_contract else {
                    self.error(
                        self.peek().span,
                        "This invariant checkpoint requires an async function",
                    );
                    return Err(());
                };
                if self.next_name_is(1, Word::Cancel) {
                    self.bump_as(HighlightKind::Keyword);
                    contract.cancel.extend(self.clause_list()?);
                } else {
                    contract.suspend.extend(self.clause_list()?);
                }
            } else if self.clause_start(Word::Cost) {
                let start = self.peek().span;
                let conditions = self.clause_list()?;
                let span = self.finish(start);
                if proof
                    || !(kind == FunctionContext::Free || kind.is_ffi())
                    || cost.is_some()
                    || conditions.len() != 1
                {
                    self.error(
                        span,
                        "An ordinary function may declare one cost clause with one bound",
                    );
                    return Err(());
                }
                let condition = conditions.into_iter().next().expect("one cost bound");
                cost = Some(Box::new(CostClause { condition, span }));
            } else if self.clause_start(Word::Effects) {
                let start = self.peek().span;
                if proof || (!trusted && (!matches!(kind, FunctionContext::Free | FunctionContext::Impl | FunctionContext::Trait | FunctionContext::Provider)
                    || async_contract.is_some()
                    || !value_params.is_empty() || trait_bound.is_some())) {
                    self.error(
                        start,
                        "An effects list belongs on a trusted FFI import or a synchronous Hue handle wrapper",
                    );
                    return Err(());
                }
                let entries = self.effect_entries()?;
                let span = self.finish(start);
                let empty_trait_projection = entries.is_empty()
                    && matches!(kind,FunctionContext::Trait|FunctionContext::Impl)
                    && allocation == AllocationEffect::Free && generics.is_empty()
                    && params.len()==1 && params[0].name=="self" && !params[0].mutable
                    && matches!(&params[0].ty.kind,TypeKind::Named(path) if path.as_slice()==["Self"]);
                if !trusted && kind!=FunctionContext::Provider && !empty_trait_projection && !entries.iter().any(|entry| {
                    matches!(&entry.kind, ExprKind::Call(callee, _, _)
                        if matches!(&callee.kind, ExprKind::Path(path) if path.len()==1 && path[0]=="BorrowHandle"))
                }) {
                    self.error(span, "An ordinary function effects list requires BorrowHandle");
                    return Err(());
                }
                if permissions.is_some() {
                    self.error(span, "A function accepts one effects list");
                    return Err(());
                }
                permissions = Some(Box::new(PermissionClause { entries, span }));
            } else if matches!(self.peek().kind, Requires | Ensures) {
                let requires_clause = self.bump().kind == Requires;
                let condition = self.expr_context(true)?;
                if requires_clause {
                    requires.push(condition);
                } else {
                    self.highlight_postcondition(&condition);
                    ensures.push(condition);
                }
                self.eat(Semi);
            } else {
                break;
            }
        }
        let declaration_only =
            !is_contract && (matches!(kind, FunctionContext::Trait | FunctionContext::Provider) || kind.is_ffi()) && self.eat(Semi);
        let foreign = if kind.is_ffi() && declaration_only {
            if cost.is_some() {
                self.error(header, "Cost bounds require a checked Hue body");
                return Err(());
            }
            Some(ForeignDeclaration {
                trust: Option::None,
                contract: trusted,
            })
        } else {
            if trusted {
                self.error(header, "The `trusted` modifier applies to FFI imports");
                return Err(());
            }
            Option::None
        };
        let expression_body = !declaration_only && is_spec && self.eat(Eq);
        let (has_body, body) = if declaration_only {
            (
                false,
                Block {
                    stmts: Vec::new(),
                    tail: Option::None,
                    span: self.previous,
                },
            )
        } else if expression_body {
            let start = self.previous;
            let expression = self.expr(0)?;
            self.expect(Semi, "`;` after specification function expression")?;
            (
                true,
                Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(expression)),
                    span: self.finish(start),
                },
            )
        } else if is_contract {
            let body = self.nested(|parser| parser.block_inner(true))?;
            let abstract_predicate =
                kind == FunctionContext::Trait && body.stmts.is_empty() && body.tail.is_none();
            (!abstract_predicate, body)
        } else {
            let mark = self.capture_types.len();
            if self.track_captures {
                self.capture_types.extend(params.iter().map(|p| (p.name.clone(), Some(p.ty.clone()))));
            }
            let body = self.block();
            self.capture_types.truncate(mark);
            (true, body?)
        };
        let runtime_requirement = runtime_requirements
            .first()
            .map(|(condition, _)| condition.span);
        let body =
            runtime_requirements
                .into_iter()
                .rev()
                .fold(body, |body, (condition, fallback)| {
                    let span = condition.span.join(body.span);
                    let fallback_span = fallback.span;
                    Block {
                        stmts: Vec::new(),
                        span,
                        tail: Some(Box::new(Expr {
                            span,
                            kind: ExprKind::If {
                                staged: false,
                                condition: Box::new(condition),
                                then_block: body,
                                else_expr: Some(Box::new(Expr {
                                    span: fallback_span,
                                    kind: ExprKind::Block(fallback),
                                })),
                            },
                        })),
                    }
                });
        let declaration = if is_contract && (body.tail.is_some() || !has_body) {
            ret = Some(Type {
                kind: TypeKind::Named(vec!["bool".into()]),
                span: header,
            });
            FunctionKind::Predicate
        } else if is_contract {
            FunctionKind::Lemma
        } else if is_spec {
            FunctionKind::Spec
        } else {
            FunctionKind::Runtime
        };
        {
            let local_scope = requires
                .iter()
                .chain(&ensures)
                .fold(self.finish(start), |span, condition| {
                    span.join(condition.span)
                });
            for param in &params {
                self.highlight_local(&param.name, local_scope);
            }
            for name in generics.iter().chain(&value_params) { self.highlight_local(name, local_scope); }
        }
        Ok(Method {
            visibility: Option::None,
            span: self.finish(start),
            has_body,
            function: Function {
                origin: FunctionOrigin::Authored,
                name,
                kind: declaration,
                allocation,
                header,
                generics,
                copy_generics,
                value_params,
                trait_bound,
                second_trait_bound,
                ffi,
                foreign,
                params,
                ret,
                requires,
                ensures,
                permissions,
                cost,
                async_contract,
                runtime_requirement,
                body: Arc::new(body),
            },
        })
    }

    fn param(&mut self, kind: FunctionContext) -> Parse<Param> {
        use TokenKind::*;
        let start = self.peek().span;
        let method = matches!(kind, FunctionContext::Trait | FunctionContext::Provider | FunctionContext::Impl);
        let pointer = method && self.eat(Amp);
        let mutable = self.eat(Mut);
        let name = self.name_as(HighlightKind::Parameter)?;
        let ty = if method && name == "self" && (pointer || !self.at(Colon)) {
            let inner = if pointer && self.eat(Colon) {
                if kind != FunctionContext::Impl {
                    self.error(
                        self.previous,
                        "Only an implementation may annotate a borrowed receiver",
                    );
                    return Err(());
                }
                self.ty()?
            } else {
                Type {
                    kind: TypeKind::Named(vec!["Self".into()]),
                    span: self.previous,
                }
            };
            if pointer {
                Type {
                    kind: TypeKind::Pointer {
                        mutable,
                        inner: Box::new(inner),
                    },
                    span: self.finish(start),
                }
            } else {
                inner
            }
        } else if pointer {
            self.error(start, "Receiver shorthand requires `self`");
            return Err(());
        } else {
            self.expect(Colon, "`:` after parameter name")?;
            self.ty()?
        };
        Ok(Param {
            name,
            mutable: mutable && !pointer,
            ty,
            span: self.finish(start),
        })
    }

    fn list<T>(
        &mut self,
        close: TokenKind,
        spelling: &str,
        mut parse: impl FnMut(&mut Self) -> Parse<T>,
    ) -> Parse<Vec<T>> {
        let mut values = Vec::new();
        while !self.at(close) {
            values.push(parse(self)?);
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(close, spelling)?;
        Ok(values)
    }

    fn type_gt(&mut self) -> Parse<()> {
        use TokenKind::*;
        if self.at(Ge) {
            let token = self.bump();
            self.previous.end -= 1;
            let span = Span {
                start: token.span.start + 1,
                ..token.span
            };
            self.virtual_token = Some(Token { kind: Eq, span });
            return Ok(());
        }
        self.expect(Gt, "`>` after generic arguments")?;
        Ok(())
    }

    fn ty(&mut self) -> Parse<Type> {
        self.nested(|parser| parser.type_inner(false))
    }

    fn trait_ty(&mut self) -> Parse<Type> {
        self.nested(|parser| parser.type_inner(true))
    }

    // Encode a concrete capacity as a synthetic nominal path member. Only the
    // resolved std family can supply members with this spelling.
    fn capacity_path(&mut self, mut path: Vec<String>) -> Parse<Vec<String>> {
        let start = self.peek().span;
        let mut values = Vec::new();
        loop {
            let capacity = usize::try_from(self.integer()?).map_err(|_| {
                self.error(start, "Capacity exceeds the frontend size limit");
            })?;
            values.push(capacity);
            if values.len() > 8 {
                self.error(
                    start,
                    "A specialization accepts at most eight compile-time values",
                );
                return Err(());
            }
            if !self.eat(TokenKind::Comma) || self.at(TokenKind::Gt) || self.at(TokenKind::Ge) {
                break;
            }
        }
        self.type_gt()?;
        path.push(value_member(&values));
        self.capacity_uses.push(CapacityUse {
            path: path[..path.len() - 1].to_vec(),
            values,
            span: start,
        });
        Ok(path)
    }

    fn array_type(&mut self, heap: bool) -> Parse<TypeKind> {
        use TokenKind::*;
        let start = self.expect(LBracket, "`[` to open array type")?.span;
        let inner = Box::new(self.ty()?);
        let len = if self.eat(Semi) {
            if !heap {
                let length = self.expr(0)?;
                self.expect(RBracket, "`]` after array extent")?;
                return match &length.kind {
                    ExprKind::Int(n) => Ok(TypeKind::InlineArray(
                        inner,
                        usize::try_from(*n).map_err(|_| {
                            self.error(length.span, "Array length exceeds the frontend size limit");
                        })?,
                    )),
                    ExprKind::Path(path) if path.len() == 1 => {
                        Ok(TypeKind::ArrayParam(inner, path[0].clone()))
                    }
                    _ => match computed_extent(&length, Option::None) {
                        Ok(count) => Ok(TypeKind::InlineArray(inner, count)),
                        Err(_) => Ok(TypeKind::ArrayExtent(inner, Box::new(length))),
                    },
                };
            }
            let len = self.integer()?;
            Some(usize::try_from(len).map_err(|_| {
                self.error(
                    self.previous,
                    "Array length exceeds the frontend size limit",
                );
            })?)
        } else {
            Option::None
        };
        self.expect(RBracket, "`]` after array type")?;
        Ok(match (heap, len) {
            (true, Some(len)) => TypeKind::Owner(Box::new(Type {
                kind: TypeKind::InlineArray(inner, len),
                span: self.finish(start),
            })),
            (false, Some(len)) => TypeKind::InlineArray(inner, len),
            (true, Option::None) => TypeKind::HeapArray(inner),
            (false, Option::None) => TypeKind::Slice(inner),
        })
    }

    fn function_type(&mut self, allocation: AllocationEffect) -> Parse<TypeKind> {
        use TokenKind::*;
        self.expect(Fn, "`fn` in function type")?;
        self.expect(LParen, "`(` before function parameter types")?;
        let params = self.list(RParen, "`)` after function parameter types", |p| p.ty())?;
        let ret = if self.eat(Arrow) {
            self.ty()?
        } else {
            Type {
                kind: TypeKind::Unit,
                span: self.previous,
            }
        };
        Ok(TypeKind::Function {
            params,
            ret: Box::new(ret),
            allocation,
        })
    }

    fn type_inner(&mut self, trait_reference: bool) -> Parse<Type> {
        use TokenKind::*;
        let start = self.peek().span;
        let mut input_names=Vec::new();
        let kind = match self.peek().kind {
            Amp => {
                self.bump();
                let mutable = self.eat(Mut);
                TypeKind::Pointer {
                    mutable,
                    inner: Box::new(self.ty()?),
                }
            }
            Caret => {
                self.bump();
                TypeKind::RawPointer {
                    mutable: self.eat(Mut),
                    inner: Box::new(self.ty()?),
                }
            }
            Star => {
                self.bump();
                let mutable = self.eat(Mut);
                if !mutable {
                    let qualifier = self.peek().span;
                    if self.name()? != "const" {
                        self.error(qualifier, "Expected const or mut on a raw C pointer");
                        return Err(());
                    }
                    self.mark(self.previous, HighlightKind::Modifier);
                }
                TypeKind::RawPointer {
                    mutable,
                    inner: Box::new(self.ty()?),
                }
            }
            Fn => self.function_type(AllocationEffect::Free)?,
            At if self.lookahead_kind(1) == Some(Fn) => {
                self.bump();
                self.function_type(AllocationEffect::MayAllocate)?
            }
            At => {
                self.bump();
                if self.at(LBracket) {
                    self.array_type(true)?
                } else {
                    TypeKind::Owner(Box::new(self.ty()?))
                }
            }
            LBracket => self.array_type(false)?,
            LParen => {
                self.bump();
                if self.eat(RParen) {
                    TypeKind::Unit
                } else {
                    let first = self.ty()?;
                    if self.eat(Comma) {
                        let mut items = vec![first];
                        items.extend(self.list(RParen, "`)` after tuple types", Self::ty)?);
                        TypeKind::Tuple(items)
                    } else {
                        self.expect(RParen, "`)` after grouped type")?;
                        first.kind
                    }
                }
            }
            Ident => {
                let mut path = self.path()?;
                self.mark(self.previous, HighlightKind::Type);
                if path.len() == 1 && path[0] == "Option" && self.eat(Lt) {
                    let inner = self.ty()?;
                    self.type_gt()?;
                    if self.eat(PathSep) {
                        path.push(self.path_member(&path)?);
                        self.mark(self.previous, HighlightKind::Type);
                        TypeKind::Generic(path, vec![inner])
                    } else {
                        TypeKind::Option(Box::new(inner))
                    }
                } else if self.at(Lt) && self.next(1) == Some(Integer) {
                    self.bump();
                    TypeKind::Named(self.capacity_path(path)?)
                } else if self.eat(Lt) {
                    if self.eat(Semi) {
                        self.capacity_expression_type(path, Vec::new(), start)?
                    } else {
                        let mut args=Vec::new();
                        loop {
                            let name=if trait_reference&&self.at(Ident)&&self.next(1)==Some(Eq) {
                                let name=self.name_as(HighlightKind::Type)?;self.bump();Some(name)
                            }else{Option::None};
                            input_names.push(name);args.push(self.ty()?);
                            if !self.eat(Comma)||self.at(Gt)||self.at(Ge)||self.at(Semi){break;}
                        }
                        if self.eat(Semi) {
                            if input_names.iter().any(Option::is_some){self.error(start,"Named caller inputs belong to trait references, not capacity types");return Err(());}
                            self.capacity_expression_type(path,args,start)?
                        } else {
                            self.type_gt()?;
                            if self.eat(PathSep) {path.push(self.name_as(HighlightKind::Type)?);}
                            TypeKind::Generic(path,args)
                        }
                    }
                } else {
                    TypeKind::Named(path)
                }
            }
            _ => {
                if !self.at(Invalid) {
                    self.error(start, "Expected a type");
                }
                return Err(());
            }
        };
        let mut ty = Type { kind, span: self.finish(start) };
        if trait_reference && self.eat(LBracket) {
            let (path, inputs) = match ty.kind {
                TypeKind::Named(path) => (path, Vec::new()),
                TypeKind::Generic(path, inputs) => (path, inputs),
                _ => {
                    self.error(ty.span, "Associated output arguments require a named trait reference");
                    return Err(());
                }
            };
            if self.at(RBracket) {
                self.error(self.peek().span, "Omit the brackets for an unconstrained associated output bound");
                return Err(());
            }
            let outputs = self.list(RBracket, "`]` after associated output arguments", |p| {
                let name = if p.at(Ident) && p.next(1)==Some(Eq) {
                    let name=p.name_as(HighlightKind::Type)?;
                    p.bump();
                    Some(name)
                } else { Option::None };
                Ok(AssociatedArgument { name, value: p.ty()? })
            })?;
            if outputs.len()>8 {
                self.error(self.previous,"An associated output list accepts at most eight arguments");
                return Err(());
            }
            ty=Type {kind:TypeKind::AssociatedRef {path,inputs,input_names,outputs},span:self.finish(start)};
        } else if trait_reference&&input_names.iter().any(Option::is_some) {
            let TypeKind::Generic(path,inputs)=ty.kind else{self.error(start,"Named caller inputs require a trait reference");return Err(());};
            ty=Type{kind:TypeKind::AssociatedRef{path,inputs,input_names,outputs:Vec::new()},span:self.finish(start)};
        } else if !trait_reference {
            while self.eat(LBracket) {
                let member = self.name_as(HighlightKind::Type)?;
                if self.eat(Comma) {
                    let mut variants=vec![member];
                    while !self.at(RBracket) {
                        variants.push(self.name_as(HighlightKind::Type)?);
                        if variants.len()>128 {self.error(self.previous,"Enum subset accepts at most 128 variant names");return Err(());}
                        if !self.eat(Comma){break;}
                    }
                    self.expect(RBracket,"`]` after enum subset variants")?;
                    ty=Type{kind:TypeKind::EnumSubset(Box::new(ty),variants),span:self.finish(start)};
                } else {
                    self.expect(RBracket, "`]` after the one associated output or enum variant name")?;
                    ty=Type{kind:TypeKind::Projection(Box::new(ty),member),span:self.finish(start)};
                }
            }
        }
        Ok(ty)
    }

    fn capacity_expression_type(&mut self, mut path: Vec<String>, payload: Vec<Type>, span: Span) -> Parse<TypeKind> {
        let expression = self.expr(8)?;
        self.type_gt()?;
        let capacity = if let ExprKind::Int(n) = expression.kind {
            Some(usize::try_from(n).map_err(|_| self.error(span, "Capacity exceeds the frontend size limit"))?)
        } else {
            computed_extent_with(&expression, &[]).ok()
        };
        if let Some(capacity) = capacity {
            self.capacity_uses.push(CapacityUse { path:path.clone(), values:vec![capacity], span });
            Ok(if !payload.is_empty() {
                TypeKind::CapacityGeneric(path,payload,capacity)
            } else {
                path.push(value_member(&[capacity]));
                TypeKind::Named(path)
            })
        } else {
            Ok(TypeKind::CapacityExpression(path,payload,Box::new(expression)))
        }
    }

    fn block(&mut self) -> Parse<Block> {
        self.nested(|parser| parser.block_inner(false))
    }

    fn block_inner(&mut self, contract_body: bool) -> Parse<Block> {
        self.import_scopes.push(BTreeMap::new());
        let previous=std::mem::replace(&mut self.record_header,false);
        let mark = self.capture_types.len();
        let block = self.block_contents(contract_body);
        self.capture_types.truncate(mark);
        self.record_header=previous;
        let scope = self.import_scopes.pop().expect("block scope");
        if let Ok(body) = &block {
            for (name, (_, declaration)) in scope {
                self.import_ranges.push((name, Span::new(declaration.file, declaration.end, body.span.end)));
            }
        }
        block
    }

    fn block_import(&mut self) -> Parse<()> {
        use TokenKind::*;
        let start = self.expect(Use, "use")?.span;
        if self.at(Ident) && &self.text[self.peek().span.start..self.peek().span.end] == "C" && self.next(1) == Some(Text) {
            self.error(start, "Import C in a platform module, then use its Hue declarations within the block");
            return Err(());
        }
        let mut imports = Vec::new();
        self.use_tree(Vec::new(), Visibility::Private, &mut imports)?;
        self.expect(Semi, "`;` after scoped import")?;
        for item in imports {
            let ItemKind::Use { mut path, alias } = item.kind else { unreachable!() };
            if let Some(authored) = &mut self.authored_scoped_imports {
                authored.insert((item.span.start,item.span.end), (path.clone(), alias.clone()));
            }
            let name = alias.unwrap_or_else(|| path.last().unwrap().clone());
            if name == "*" {
                self.error(item.span, "Scoped imports need explicit names or a named import group");
                continue;
            }
            // Scoped aliases in one lexical scope have one hidden spelling,
            // and are classified into value/macro namespaces by the resolver.
            // A repeated same-namespace import remains an error there.
            if let Some((previous, _)) = self.import_scopes.iter().rev().find_map(|scope| scope.get(&path[0])) {
                path[0] = previous.clone();
            }
            let declaration = self.finish(start);
            let hidden = self.import_scopes.last().and_then(|scope| scope.get(&name))
                .map(|(existing, _)| existing.clone())
                .unwrap_or_else(|| format!("$scope_import_{}_{}_{}", start.file, start.start, self.local_imports.len()));
            self.import_scopes.last_mut().unwrap().entry(name).or_insert((hidden.clone(), declaration));
            self.local_imports.push(Item { visibility: Visibility::Private, span: item.span,
                kind: ItemKind::Use { path, alias: Some(hidden) } });
        }
        Ok(())
    }

    fn block_contents(&mut self, contract_body: bool) -> Parse<Block> {
        use TokenKind::*;
        let start = self.expect(LBrace, "`{` to open a block")?.span;
        let mut stmts = Vec::new();
        let mut tail = Option::None;
        while !(self.at(RBrace) || self.at(Eof) || self.block_item_start()) {
            if self.eat(Semi) {
                continue;
            }
            let before = self.at;
            if self.at(Use) {
                if self.block_import().is_err() { self.recover_statement(before); }
                continue;
            }
            if self.directive_start() && !self.lexical_selector()
                || self.proof_assertion_start()
                || matches!(
                    self.peek().kind,
                    Let | Assert | Return | Break | Continue | While | Loop
                )
                || !contract_body && (self.at(For) || self.at(Hash) && self.next(1) == Some(For))
            {
                match self.stmt() {
                    Ok(stmt) => stmts.push(stmt),
                    Err(()) => self.recover_statement(before),
                }
                continue;
            }
            let threaded = self.threaded_start();
            let expr = match self.expr(0) {
                Ok(expr) => expr,
                Err(()) => {
                    self.recover_statement(before);
                    continue;
                }
            };
            if self.eat(Semi) || (threaded && self.tokens[self.at - 1].kind == RBrace) {
                stmts.push(Stmt {
                    span: self.finish(expr.span),
                    kind: StmtKind::Expr(expr),
                });
            } else if self.at(RBrace) {
                tail = Some(Box::new(expr));
                break;
            } else if matches!(
                expr.kind,
                ExprKind::If { .. }
                    | ExprKind::Match(..)
                    | ExprKind::Block(_)
                    | ExprKind::ComptimeBlock(_)
            ) || matches!(&expr.kind, ExprKind::InlineC(c) if c.ret.is_none())
            {
                stmts.push(Stmt {
                    span: expr.span,
                    kind: StmtKind::Expr(expr),
                });
            } else {
                self.error(self.peek().span, "Expected `;` after expression");
                self.recover_statement(before);
            }
        }
        {
            let end = self.peek().span.start;
            for stmt in &stmts {
                let scope = Span::new(start.file, stmt.span.end, end);
                match &stmt.kind {
                    StmtKind::Let { name, .. } | StmtKind::UncheckedRead { name, .. } => self.highlight_local(name, scope),
                    StmtKind::LetDestructure { pattern, .. } => {
                        for name in pattern.bindings() {
                            self.highlight_local(name, scope);
                        }
                    }
                    _ => {}
                }
            }
        }
        self.expect(RBrace, "`}` after block")?;
        Ok(Block {
            stmts,
            tail,
            span: self.finish(start),
        })
    }

    fn recover_statement(&mut self, before: usize) {
        use TokenKind::*;
        if self.at == before && !(self.at(RBrace) || self.at(Eof) || self.block_item_start()) {
            self.bump();
        }
        let mut depth = 0_usize;
        while !self.block_item_start() {
            if depth == 0 && (self.directive_start() || self.proof_assertion_start()) {
                break;
            }
            match self.peek().kind {
                Eof => break,
                RBrace if depth == 0 => break,
                Let | Assert | Return | Break | Continue | While | Loop | For | If | Match
                    if depth == 0 =>
                {
                    break;
                }
                Semi if depth == 0 => {
                    self.bump();
                    break;
                }
                LBrace => depth += 1,
                RBrace => depth -= 1,
                _ => {}
            }
            self.bump();
        }
    }

    fn invariants(&mut self) -> Parse<Vec<Expr>> {
        let mut invariants = Vec::new();
        loop {
            if self.clause_start(Word::Inv) {
                invariants.extend(self.clause_list()?);
            } else if self.eat(TokenKind::Invariant) {
                invariants.push(self.expr(0)?);
                self.eat(TokenKind::Semi);
            } else {
                break;
            }
        }
        Ok(invariants)
    }

    fn directive_stmt(&mut self) -> Parse<Stmt> {
        use TokenKind::*;
        if self.target_selector().is_some() {
            self.error(
                self.peek().span,
                "OS selectors guard declarations and methods, not executable statements",
            );
            return Err(());
        }
        let first = self.directive()?;
        let start = first.span;
        let kind = match first.name.as_str() {
            "assert" => StmtKind::Assert(first.argument),
            "check" => {
                self.expect(Semi, "`;` after runtime check")?;
                StmtKind::Check(first.argument)
            }
            "invariant" => {
                let mut invariants = vec![first.argument];
                while self.directive_start()
                    && self.next(self.attribute_name_offset()) == Some(Invariant)
                {
                    invariants.push(self.directive()?.argument);
                }
                if self.eat(For) {
                    let kind = self.for_kind(invariants, false)?;
                    return Ok(Stmt {
                        kind,
                        span: self.finish(start),
                    });
                }
                let condition = if self.eat(While) {
                    Some(self.expr(0)?)
                } else if self.eat(Loop) {
                    Option::None
                } else {
                    self.error(
                        start,
                        "An invariant directive must immediately precede `while`, `loop`, or `for`",
                    );
                    return Err(());
                };
                invariants.extend(self.invariants()?);
                let body = self.block()?;
                if let Some(condition) = condition {
                    StmtKind::While {
                        condition,
                        invariants,
                        body,
                    }
                } else {
                    StmtKind::Loop { invariants, body }
                }
            }
            "requires" | "ensures" => {
                self.error(
                    start,
                    "Function contract directives must precede the declaration",
                );
                return Err(());
            }
            "allocator" => StmtKind::Allocator(first),
            "target" | "asset" | "icon" => {
                self.error(start, "Project directives belong at the project root");
                return Err(());
            }
            _ => {
                self.error(
                    start,
                    format!("Unknown local compiler directive '{}'", first.name),
                );
                return Err(());
            }
        };
        Ok(Stmt {
            kind,
            span: self.finish(start),
        })
    }

    fn trust_stmt(&mut self) -> Parse<Stmt> {
        use TokenKind::*;
        let start = self.peek().span;
        if !self.modern_attribute_start() {self.legacy_metadata_here();}
        self.expect(Hash, "`#` before trust directive")?;
        let modern = self.eat(LBracket);
        let trust = self.expect(Ident, "`trust` after `#`")?;
        if &self.text[trust.span.start..trust.span.end] != Word::Trust.spelling() {
            self.error(trust.span, "Expected `trust` after `#`");
            return Err(());
        }
        self.mark(trust.span, if modern { HighlightKind::Directive } else { HighlightKind::Keyword });
        self.expect(if modern { LParen } else { LBracket }, "trust directive arguments")?;
        let condition = self.expr(0)?;
        let reason = self.review_reason()?;
        if modern { self.expect(RParen, "`)` after trust arguments")?; }
        self.expect(RBracket, "`]` after trust directive")?;
        self.expect(Semi, "`;` after trust directive")?;
        Ok(Stmt {
            kind: StmtKind::Trust(condition, reason),
            span: self.finish(start),
        })
    }

    fn review_reason(&mut self) -> Parse<String> {
        use TokenKind::*;
        self.expect(Comma, "comma before the reason")?;
        let key = self.expect(Ident, "`reason` in directive")?;
        if &self.text[key.span.start..key.span.end] != "reason" {
            self.error(key.span, "Expected `reason` in directive");
            return Err(());
        }
        self.expect(Eq, "`=` after reason")?;
        let reason = self.ffi_text("a reason string")?;
        if reason.trim().is_empty() {
            self.error(self.previous, "Reason must be nonblank");
            return Err(());
        }
        Ok(reason)
    }

    fn unchecked_read_stmt(&mut self) -> Parse<Stmt> {
        use TokenKind::*;
        let start = self.peek().span;
        if !self.modern_attribute_start() {self.legacy_metadata_here();}
        self.expect(Hash, "`#` before unchecked directive")?;
        let modern = self.eat(LBracket);
        let unchecked = self.expect(Ident, "`unchecked` after `#`")?;
        if &self.text[unchecked.span.start..unchecked.span.end] != Word::Unchecked.spelling() {
            self.error(unchecked.span, "Expected `unchecked` after `#`");
            return Err(());
        }
        self.mark(unchecked.span, if modern { HighlightKind::Directive } else { HighlightKind::Keyword });
        self.expect(if modern { LParen } else { LBracket }, "unchecked directive arguments")?;
        let category = self.expect(Ident, "`bounds` in unchecked directive")?;
        if &self.text[category.span.start..category.span.end] != "bounds" {
            self.error(category.span, "Expected `bounds` in unchecked directive");
            return Err(());
        }
        let reason = self.review_reason()?;
        if modern { self.expect(RParen, "`)` after unchecked arguments")?; }
        self.expect(RBracket, "`]` after unchecked directive")?;
        self.expect(Let, "`let` after unchecked directive")?;
        let name = self.name_as(HighlightKind::Variable)?;
        if self.at(Colon) {
            self.error(
                self.peek().span,
                "Unchecked reads do not accept a type annotation",
            );
            return Err(());
        }
        self.expect(Eq, "`=` before unchecked read value")?;
        let value = self.expr(0)?;
        self.expect(Semi, "`;` after unchecked read")?;
        Ok(Stmt {
            kind: StmtKind::UncheckedRead {
                name,
                value,
                reason,
            },
            span: self.finish(start),
        })
    }

    fn stmt(&mut self) -> Parse<Stmt> {
        use TokenKind::*;
        let name = self.attribute_name_offset();
        if self.at(Hash) && self.next_name_is(name, Word::Trust) && matches!(self.next(name+1), Some(LBracket | LParen)) {
            return self.trust_stmt();
        }
        if self.at(Hash) && self.next_name_is(name, Word::Unchecked) && matches!(self.next(name+1), Some(LBracket | LParen))
        {
            return self.unchecked_read_stmt();
        }
        if self.directive_start() {
            return self.directive_stmt();
        }
        let start = self.peek().span;
        if self.at(Hash) && self.next(1) == Some(For) {
            self.bump();
            self.bump_as(HighlightKind::Keyword);
            let kind = self.for_kind(Vec::new(), true)?;
            return Ok(Stmt {
                kind,
                span: self.finish(start),
            });
        }
        if self.proof_assertion_start() {
            let comparison = self.proof_comparison_operator();
            let modern=self.modern_attribute_start();
            if !modern{self.legacy_metadata_here();}
            self.bump();
            if modern{self.expect(LBracket,"opening bracket before proof comparison")?;}
            self.bump_as(HighlightKind::Directive);
            let bracket = !modern && self.eat(LBracket);
            let predicate = if let Some(operator) = comparison {
                if bracket {
                    let left = self.expr(0)?;
                    self.expect(Comma, "comma between proof comparison operands")?;
                    let right = self.expr(0)?;
                    self.eat(Comma);
                    let close = self.expect(RBracket, "`]` after proof comparison")?.span;
                    self.expect(Semi, "`;` after proof assertion")?;
                    Expr {
                        span: left.span.join(close),
                        kind: ExprKind::Binary(operator, Box::new(left), Box::new(right)),
                    }
                } else {
                    let open = self
                        .expect(LParen, "opening parenthesis after proof comparison")?
                        .span;
                    let left = self.expr(0)?;
                    self.expect(Comma, "comma between proof comparison operands")?;
                    let right = self.expr(0)?;
                    self.eat(Comma);
                    let close = self
                        .expect(RParen, "closing parenthesis after proof comparison")?
                        .span;
                    if modern{self.expect(RBracket, "closing bracket after proof comparison")?;}
                    self.expect(Semi, "semicolon after proof assertion")?;
                    Expr {
                        span: open.join(close),
                        kind: ExprKind::Binary(operator, Box::new(left), Box::new(right)),
                    }
                }
            } else if bracket {
                let predicate = if self.eat(Colon) {
                    let block = self.block()?;
                    Expr {
                        span: block.span,
                        kind: ExprKind::Block(block),
                    }
                } else {
                    self.expr(0)?
                };
                self.expect(RBracket, "`]` after proof assertion")?;
                self.expect(Semi, "`;` after proof assertion")?;
                predicate
            } else if self.at(LBrace) {
                let block = self.block()?;
                self.eat(Semi);
                Expr {
                    span: block.span,
                    kind: ExprKind::Block(block),
                }
            } else {
                let predicate = self.expr(0)?;
                self.expect(Semi, "`;` after proof assertion")?;
                predicate
            };
            return Ok(Stmt {
                kind: StmtKind::Assert(predicate),
                span: self.finish(start),
            });
        }
        let kind = match self.bump().kind {
            Let => self.let_binding()?,
            Assert => {
                let predicate = self.expr(0)?;
                self.expect(Semi, "`;` after assertion")?;
                StmtKind::Assert(predicate)
            }
            Return => {
                let value = if self.at(Semi) {
                    Option::None
                } else {
                    Some(self.expr(0)?)
                };
                self.expect(Semi, "`;` after return")?;
                StmtKind::Return(value)
            }
            Break => {
                self.expect(Semi, "`;` after break")?;
                StmtKind::Break
            }
            Continue => {
                self.expect(Semi, "`;` after continue")?;
                StmtKind::Continue
            }
            While => {
                let condition = self.expr_context(true)?;
                let invariants = self.invariants()?;
                let body = self.block()?;
                StmtKind::While {
                    condition,
                    invariants,
                    body,
                }
            }
            Loop => {
                let invariants = self.invariants()?;
                let body = self.block()?;
                StmtKind::Loop { invariants, body }
            }
            For => self.for_kind(Vec::new(), false)?,
            _ => unreachable!("only statement starters are dispatched here"),
        };
        Ok(Stmt {
            kind,
            span: self.finish(start),
        })
    }

    fn for_kind(&mut self, mut invariants: Vec<Expr>, staged: bool) -> Parse<StmtKind> {
        use TokenKind::*;
        let binding_span = self.peek().span;
        let binding = if self.at(LParen)
            || self.at(Ident) && matches!(self.next(1), Some(LBrace | PathSep))
        {
            ForBinding::Product(self.product_pattern()?)
        } else {
            ForBinding::Name(self.name_as(HighlightKind::Variable)?)
        };
        self.expect(TokenKind::In, "`in` after for binding")?;
        // Canonical staged spelling makes the intrinsic explicit, while keeping
        // the original fields_of[T] spelling source-compatible inside #for.
        let offset=usize::from(self.at(Hash));
        if staged && self.next(offset)==Some(Ident) && self.next(offset+1)==Some(LBracket)
            && self.tokens.get(self.at+offset).is_some_and(|token|
                &self.text[token.span.start..token.span.end]=="fields_of")
        {
            self.eat(Hash);
            let ForBinding::Name(name) = binding else {
                self.error(binding_span, "A reflected field loop binds one name");
                return Err(());
            };
            let at = self.bump_as(HighlightKind::Function).span;
            self.bump();
            let ty = self.ty()?;
            self.expect(RBracket, "closing bracket after reflected type")?;
            let source = Expr {
                span: self.finish(at),
                kind: ExprKind::FieldsOf(Box::new(ty)),
            };
            let body = self.block()?;
            self.highlight_local(&name, body.span);
            return Ok(StmtKind::ForFields { name, source, body });
        }
        let first = self.expr_context(true)?;
        let end = if self.eat(TokenKind::DotDot) {
            Some(self.expr_context(true)?)
        } else {
            Option::None
        };
        let binding_scope = self.peek().span;
        invariants.extend(self.invariants()?);
        if staged && (end.is_none() || !invariants.is_empty()) {
            self.error(
                binding_span,
                "#for needs start..end or fields_of[Type], with no loop invariant",
            );
            return Err(());
        }
        let body = self.block()?;
        let scope = if end.is_some() {
            binding_scope.join(body.span)
        } else {
            body.span
        };
        match &binding {
            ForBinding::Name(name) => self.highlight_local(name, scope),
            ForBinding::Product(pattern) => {
                for name in pattern.bindings() {
                    self.highlight_local(name, scope);
                }
            }
        }
        Ok(if let Some(end) = end {
            let ForBinding::Name(name) = binding else {
                self.error(binding_span, "A range loop binds a single integer index");
                return Err(());
            };
            StmtKind::ForRange {
                staged,
                name,
                start: first,
                end,
                invariants,
                body,
            }
        } else {
            StmtKind::For {
                binding,
                iterable: first,
                invariants,
                body,
            }
        })
    }

    fn let_binding(&mut self) -> Parse<StmtKind> {
        use TokenKind::*;
        let mutable = self.eat(Mut);
        let product_pattern =
            self.at(LParen) || self.at(Ident) && matches!(self.next(1), Some(LBrace | PathSep));
        if product_pattern {
            if mutable {
                self.error(self.previous, "A destructuring binding cannot be `mut`");
                return Err(());
            }
            let pattern = self.product_pattern()?;
            let ty = if self.eat(Colon) {
                Some(self.ty()?)
            } else {
                Option::None
            };
            self.expect(Eq, "`=` before destructuring initializer")?;
            let init = self.expr(0)?;
            self.expect(Semi, "`;` after destructuring binding")?;
            return Ok(StmtKind::LetDestructure { pattern, ty, init });
        }
        let name = self.name()?;
        let ty = if self.eat(Colon) {
            Some(self.ty()?)
        } else {
            Option::None
        };
        let init = if self.eat(Eq) {
            Some(self.expr(0)?)
        } else {
            Option::None
        };
        self.expect(Semi, "`;` after binding")?;
        if self.track_captures {
            let inferred = ty.clone().or_else(|| match &init.as_ref()?.kind {
                ExprKind::Record(path, _) => Some(Type { kind: TypeKind::Named(path.clone()), span: init.as_ref()?.span }),
                ExprKind::Path(path) if path.len() == 1 => self.capture_types.iter().rev()
                    .find(|(n, _)| n == &path[0]).and_then(|(_, t)| t.clone()),
                _ => Option::None,
            });
            self.capture_types.push((name.clone(), inferred));
        }
        Ok(StmtKind::Let {
            name,
            mutable,
            ty,
            init,
        })
    }

    fn expr_context(&mut self, header: bool) -> Parse<Expr> {
        let previous=std::mem::replace(&mut self.record_header,header);
        let result=self.expr(0);
        self.record_header=previous;
        result
    }

    fn expr(&mut self, minimum: u8) -> Parse<Expr> {
        self.nested(|p| p.expr_inner(minimum))
    }

    fn expr_inner(&mut self, minimum: u8) -> Parse<Expr> {
        use TokenKind::*;
        let mut left = self.prefix()?;
        let mut chain = 0;
        loop {
            let start = left.span;
            let kind = match self.peek().kind {
                LParen => {
                    self.bump();
                    let args = self.list(RParen, "`)` after arguments", |p| p.expr_context(false))?;
                    ExprKind::Call(Box::new(left), args, AllocationEffect::Free)
                }
                At if self.lookahead_kind(1) == Some(LParen) => {
                    self.bump();
                    self.bump();
                    let args = self.list(RParen, "`)` after arguments", |p| p.expr_context(false))?;
                    ExprKind::Call(Box::new(left), args, AllocationEffect::MayAllocate)
                }
                LBracket if self.directive_start() => break,
                LBracket => {
                    self.bump();
                    let index = self.expr_context(false)?;
                    if self.eat(DotDot) {
                        let end = self.expr_context(false)?;
                        self.expect(RBracket, "`]` after slice range")?;
                        ExprKind::Subslice {
                            base: Box::new(left),
                            start: Box::new(index),
                            end: Box::new(end),
                        }
                    } else {
                        self.expect(RBracket, "`]` after index")?;
                        ExprKind::Index(Box::new(left), Box::new(index))
                    }
                }
                Dot if self.lookahead_kind(1) == Some(Integer) => {
                    self.bump();
                    let field_span = self.peek().span;
                    let name = self.integer()?.to_string();
                    self.mark(field_span, HighlightKind::Property);
                    ExprKind::Field(Box::new(left), name, field_span)
                }
                Dot => {
                    self.bump();
                    let field_span = self.peek().span;
                    let name = self.name()?;
                    let marked = self.eat(At);
                    if marked || self.at(LParen) {
                        self.mark(field_span, HighlightKind::Method);
                        self.expect(LParen, "`(` after method name or allocation marker")?;
                        let args =
                            self.list(RParen, "`)` after method arguments", |p| p.expr_context(false))?;
                        ExprKind::Method(
                            Box::new(left),
                            name,
                            args,
                            AllocationEffect::from_marker(marked),
                        )
                    } else {
                        self.mark(field_span, HighlightKind::Property);
                        ExprKind::Field(Box::new(left), name, field_span)
                    }
                }
                Ident if self.virtual_token.is_none() && self.next_name_is(0, Word::Is) => {
                    if EQUALITY_PRECEDENCE < minimum {
                        break;
                    }
                    self.bump_as(HighlightKind::Keyword);
                    ExprKind::IsVariant(Box::new(left), self.variant_pattern_path()?)
                }
                token => {
                    let operator = if token == Ident
                        && self.virtual_token.is_none()
                        && self.next_name_is(0, Word::Implies)
                    {
                        Some((3, 3, Infix::Implies))
                    } else {
                        infix(token)
                    };
                    let Some((left_power, right_power, op)) = operator else {
                        break;
                    };
                    if left_power < minimum {
                        break;
                    }
                    if matches!(op, Infix::Implies) {
                        self.bump_as(HighlightKind::Keyword);
                    } else {
                        self.bump();
                    }
                    let right = Box::new(self.expr(right_power)?);
                    match op {
                        Infix::Binary(op) => ExprKind::Binary(op, Box::new(left), right),
                        Infix::Assign(op) => ExprKind::Assign(op, Box::new(left), right),
                        Infix::Implies => ExprKind::Binary(
                            BinOp::Or,
                            Box::new(Expr {
                                kind: ExprKind::Unary(UnOp::Not, Box::new(left)),
                                span: start,
                            }),
                            right,
                        ),
                    }
                }
            };
            left = Expr {
                kind,
                span: self.finish(start),
            };
            chain += 1;
            if chain > MAX_EXPRESSION_CHAIN {
                self.error(
                    self.previous,
                    "Expression chain exceeds the supported limit",
                );
                return Err(());
            }
        }
        Ok(left)
    }

    fn literal(&mut self) -> Parse<ExprKind> {
        let token = self.bump();
        let contents = &self.text[token.span.start + 1..token.span.end - 1];
        if token.kind == TokenKind::Char {
            let mut value = '\0';
            decode_literal(contents, b'\'', |ch| value = ch)
                .map_err(|message| self.error(token.span, message))?;
            Ok(ExprKind::Char(value))
        } else {
            let mut value = String::with_capacity(contents.len());
            decode_literal(contents, b'"', |ch| value.push(ch))
                .map_err(|message| self.error(token.span, message))?;
            Ok(ExprKind::Text(value))
        }
    }

    fn stage_path_starts(&self) -> bool {
        use TokenKind::*;
        let mut offset = 0;
        while self.next(offset) == Some(Ident) {
            offset += 1;
            match self.next(offset) {
                Some(LParen | LBracket) => return true,
                Some(At) => return self.next(offset + 1) == Some(LParen),
                Some(PathSep) => offset += 1,
                _ => return false,
            }
        }
        false
    }

    fn variant_pattern_path(&mut self) -> Parse<Vec<String>> {
        let start = self.peek().span;
        let path = self.path()?;
        if path.len() < 2 {
            self.error(
                self.finish(start),
                "Expected an enum variant such as `Enum::Variant`",
            );
            return Err(());
        }
        self.mark(self.tokens[self.at - 3].span, HighlightKind::Type);
        self.mark(self.previous, HighlightKind::EnumMember);
        Ok(path)
    }

    fn payload_pattern(&mut self) -> Parse<PayloadPattern> {
        let name = self.name()?;
        Ok(if name == "_" {
            PayloadPattern::Wildcard
        } else {
            PayloadPattern::Bind(name)
        })
    }

    fn named_payload_patterns(&mut self) -> Parse<Vec<NamedPayloadPattern>> {
        use TokenKind::*;
        self.expect(LBrace, "`{` before named fields in pattern")?;
        self.list(RBrace, "`}` after named fields in pattern", |p| {
            let span = p.peek().span;
            let name = p.name_as(HighlightKind::Property)?;
            let pattern = if p.eat(Colon) {
                p.payload_pattern()?
            } else if name == "_" {
                PayloadPattern::Wildcard
            } else {
                PayloadPattern::Bind(name.clone())
            };
            Ok(NamedPayloadPattern {
                name,
                pattern,
                span: p.finish(span),
            })
        })
    }

    fn product_pattern(&mut self) -> Parse<ProductPattern> {
        use TokenKind::*;
        if self.eat(LParen) {
            if self.eat(RParen) {
                return Ok(ProductPattern::Tuple(Vec::new()));
            }
            let first = self.payload_pattern()?;
            self.expect(Comma, "`,` after first tuple binding")?;
            let mut patterns = vec![first];
            patterns.extend(self.list(RParen, "`)` after tuple pattern", Self::payload_pattern)?);
            Ok(ProductPattern::Tuple(patterns))
        } else {
            let path = self.path()?;
            self.mark(self.previous, HighlightKind::Type);
            Ok(ProductPattern::Record(path, self.named_payload_patterns()?))
        }
    }

    fn match_pattern(&mut self) -> Parse<MatchPattern> {
        use TokenKind::*;
        let start = self.peek().span;
        Ok(match self.peek().kind {
            True | False => MatchPattern::Bool(self.bump().kind == True),
            None => {
                self.bump();
                MatchPattern::None
            }
            Ident if self.next(1) == Some(PathSep) => {
                let path = self.variant_pattern_path()?;
                let payload = if self.eat(LParen) {
                    VariantPattern::Tuple(self.list(
                        RParen,
                        "`)` after variant payload patterns",
                        Self::payload_pattern,
                    )?)
                } else if self.at(LBrace) {
                    VariantPattern::Named(self.named_payload_patterns()?)
                } else {
                    VariantPattern::Unit
                };
                MatchPattern::Variant { path, payload }
            }
            Ident if &self.text[start.start..start.end] == "_" => {
                self.bump();
                MatchPattern::Wildcard
            }
            Ident if &self.text[start.start..start.end] == "Some" => {
                self.bump_as(HighlightKind::EnumMember);
                self.expect(LParen, "`(` after Some")?;
                let name = self.name()?;
                self.expect(RParen, "`)` after payload binding")?;
                MatchPattern::Some(name)
            }
            _ => {
                self.error(
                    start,
                    "Expected a Boolean, Option, qualified enum variant or wildcard pattern",
                );
                return Err(());
            }
        })
    }

    // Pure target facts are known before imports are discovered. Parse inactive
    // branches for syntax errors, but do not publish their synthetic imports or
    // scan their tokens for modules. Generic/type-dependent conditions still
    // use ordinary staged evaluation after resolution.
    fn early_target_condition(&self, expr:&Expr)->Option<bool>{
        match &expr.kind {
            ExprKind::Bool(value)=>Some(*value),
            ExprKind::Layout(LayoutQuery::TargetShaderBackend(name),_)=>self.shader_backend.map(|b|b==name),
            ExprKind::Layout(LayoutQuery::TargetFeature(name),_)=>self.os.map(|_|self.features.is_some_and(|f|f.contains(name))),
            ExprKind::Layout(LayoutQuery::TargetOs(name),_)=>self.os.map(|os|os.name()==name),
            ExprKind::Unary(UnOp::Not,inner)=>self.early_target_condition(inner).map(|v|!v),
            ExprKind::Binary(BinOp::And,left,right)=>Some(self.early_target_condition(left)?&&self.early_target_condition(right)?),
            ExprKind::Binary(BinOp::Or,left,right)=>Some(self.early_target_condition(left)?||self.early_target_condition(right)?),
            _=>None,
        }
    }

    fn branch_checkpoint(&self)->(usize,usize,usize,usize,bool,usize){
        (self.local_imports.len(),self.import_ranges.len(),self.inactive.len(),self.capacity_uses.len(),self.has_staging,self.local_bindings.len())
    }

    fn discard_branch(&mut self, mark:(usize,usize,usize,usize,bool,usize),span:Span){
        self.local_imports.truncate(mark.0);
        self.import_ranges.truncate(mark.1);
        self.inactive.truncate(mark.2);
        self.capacity_uses.truncate(mark.3);
        self.has_staging=mark.4;
        self.local_bindings.truncate(mark.5);
        self.inactive.push(span);
    }

    fn if_kind(&mut self, staged: bool) -> Parse<ExprKind> {
        use TokenKind::*;
        self.bump_as(HighlightKind::Keyword);
        let condition = Box::new(self.expr_context(true)?);
        let selected=if staged && self.os.is_some(){self.early_target_condition(&condition)}else{Option::None};
        let checkpoint=self.branch_checkpoint();
        let mut then_block = self.block()?;
        if selected==Some(false){
            self.discard_branch(checkpoint,then_block.span);
            then_block=Block{stmts:vec![],tail:Option::None,span:then_block.span};
        }
        let has_else = if staged {
            if self.at(Hash) && self.next(1) == Some(Else) {
                self.bump();
                self.bump_as(HighlightKind::Keyword);
                true
            } else {
                false
            }
        } else {
            self.eat(Else)
        };
        let else_expr = if has_else {
            let chained = if staged {
                self.at(Hash) && self.next(1) == Some(If)
            } else {
                self.at(If)
            };
            if !chained && !self.at(LBrace) {
                self.error(
                    self.peek().span,
                    if staged {
                        "Expected a block or #if after #else"
                    } else {
                        "Expected if or a block after else"
                    },
                );
                return Err(());
            }
            let checkpoint=self.branch_checkpoint();
            let mut branch=self.nested(Self::prefix)?;
            if selected==Some(true){
                self.discard_branch(checkpoint,branch.span);
                branch.kind=ExprKind::Block(Block{stmts:vec![],tail:Option::None,span:branch.span});
            }
            Some(Box::new(branch))
        } else {
            Option::None
        };
        Ok(ExprKind::If {
            staged,
            condition,
            then_block,
            else_expr,
        })
    }

    fn staged_match(&mut self) -> Parse<ExprKind> {
        use TokenKind::*;
        let start = self.bump_as(HighlightKind::Keyword).span;
        let subject = self.expr_context(true)?;
        self.expect(LBrace, "opening brace after #match subject")?;
        let mut cases = Vec::new();
        let mut fallback = Option::None;
        let mut value_patterns = false;
        while !self.at(RBrace) && !self.at(Eof) {
            if cases.len() == 64 {
                self.error(start, "#match supports at most 64 tested cases");
                return Err(());
            }
            if self.at(Ident) && &self.text[self.peek().span.start..self.peek().span.end] == "_" {
                let at = self.bump().span;
                self.expect(FatArrow, "arrow after the wildcard case")?;
                fallback = Some((at, self.expr_context(false)?));
                self.eat(Comma);
                break;
            }
            let at = self.peek().span;
            let at_name = |name: &str| {
                self.at(Ident) && &self.text[self.peek().span.start..self.peek().span.end] == name
            };
            let option_pattern = self.at(None) || at_name("Some") && self.next(1) == Some(LParen);
            let mut path_end = 1;
            if self.at(Ident) {
                while self.next(path_end) == Some(PathSep) && self.next(path_end + 1) == Some(Ident)
                {
                    path_end += 2;
                }
            }
            let qualified_pattern =
                path_end > 1 && matches!(self.next(path_end), Some(LParen | LBrace));
            let (test, legacy) = if option_pattern || qualified_pattern {
                value_patterns = true;
                (Option::None, Some(self.match_pattern()?))
            } else {
                let expr = self.expr(0)?;
                let legacy = match &expr.kind {
                    ExprKind::Bool(value) => Some(MatchPattern::Bool(*value)),
                    ExprKind::Path(path) if path.len() >= 2 => Some(MatchPattern::Variant {
                        path: path.clone(),
                        payload: VariantPattern::Unit,
                    }),
                    _ => Option::None,
                };
                (Some(expr), legacy)
            };
            self.expect(FatArrow, "arrow after the #match case")?;
            let value = self.expr_context(false)?;
            if let Some(MatchPattern::Some(name)) = &legacy {
                self.highlight_local(name, value.span);
            }
            if let Some(MatchPattern::Variant { payload, .. }) = &legacy {
                for name in payload.bindings() {
                    self.highlight_local(name, value.span);
                }
            }
            cases.push((at, test, legacy, value));
            if self.at(RBrace) {
                break;
            }
            self.expect(Comma, "comma between #match cases")?;
        }
        let close = self
            .expect(RBrace, "closing brace after #match cases")?
            .span;

        // Before typed staging, #match evaluated an ordinary match at
        // compile time. Keep exhaustive Boolean and value patterns on that
        // path; staged scalar/type dispatch adds case expressions and a
        // fallback, it does not replace Option or enum pattern matching.
        let legacy = cases.iter().all(|(_, _, pattern, _)| pattern.is_some());
        if legacy
            && (value_patterns
                || fallback.is_none()
                || cases.iter().any(|(_, _, pattern, _)| {
                    matches!(pattern, Some(MatchPattern::Variant { .. }))
                })
                || matches!(subject.kind, ExprKind::Call(..)))
        {
            let mut arms = cases
                .into_iter()
                .map(|(span, _, pattern, value)| MatchArm {
                    pattern: pattern.expect("all legacy patterns"),
                    span,
                    value,
                })
                .collect::<Vec<_>>();
            if let Some((span, value)) = fallback {
                arms.push(MatchArm {
                    pattern: MatchPattern::Wildcard,
                    span,
                    value,
                });
            }
            return Ok(ExprKind::Comptime(Box::new(Expr {
                span: start.join(close),
                kind: ExprKind::Match(Box::new(subject), arms),
            })));
        }

        if cases.is_empty() || fallback.is_none() || value_patterns {
            self.error(
                start,
                "staged type/scalar #match needs tested cases and a final wildcard",
            );
            return Err(());
        }
        let mut otherwise = fallback.unwrap().1;
        for (at, pattern, _, value) in cases.into_iter().rev() {
            let condition = Box::new(Expr {
                span: at,
                kind: ExprKind::Binary(
                    BinOp::Eq,
                    Box::new(subject.clone()),
                    Box::new(pattern.unwrap()),
                ),
            });
            let at = at.join(value.span);
            let then_block = if let ExprKind::Block(block) = value.kind {
                block
            } else {
                Block {
                    stmts: Vec::new(),
                    span: value.span,
                    tail: Some(Box::new(value)),
                }
            };
            otherwise = Expr {
                span: at,
                kind: ExprKind::If {
                    staged: true,
                    condition,
                    then_block,
                    else_expr: Some(Box::new(otherwise)),
                },
            };
        }
        Ok(otherwise.kind)
    }

    fn arrow_closure_starts(&self) -> bool {
        if !self.at(TokenKind::LParen) { return false; }
        let mut depth = 0usize;
        for (i, token) in self.tokens.iter().enumerate().skip(self.at) {
            match token.kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        return self.tokens.get(i + 1).is_some_and(|t| t.kind == TokenKind::FatArrow);
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
        }
        false
    }

    fn arrow_closure(&mut self) -> Parse<ExprKind> {
        self.has_staging = true;
        use TokenKind::*;
        self.expect(LParen, "closure parameter list")?;
        let params = self.list(RParen, "closing closure parameter list", |p| {
            let start = p.peek().span;
            let name = p.name()?;
            let ty = if p.eat(Colon) { Some(p.ty()?) } else { Option::None };
            Ok(ClosureParam { name, ty, span: p.finish(start) })
        })?;
        let mut names = std::collections::HashSet::new();
        for parameter in &params {
            if !names.insert(parameter.name.as_str()) || parameter.name == "self" {
                self.error(parameter.span, "duplicate or reserved closure parameter");
                return Err(());
            }
        }
        self.expect(FatArrow, "arrow after closure parameters")?;
        let body = Box::new(self.expr(0)?);
        for parameter in &params { self.highlight_local(&parameter.name, body.span); }
        Ok(ExprKind::ArrowClosure { params, body })
    }

    fn feature_block(&mut self) -> Parse<ExprKind> {
        use TokenKind::*;
        let start = self.peek().span;
        let modern = self.modern_attribute_start();
        let feature = self.next_name_is(self.attribute_name_offset(), Word::Feature);
        let host = self.target_selector();
        if !modern { self.legacy_metadata_here(); }
        self.bump();
        if modern { self.expect(LBracket, "`[` before scope selector")?; }
        self.bump_as(if modern { HighlightKind::Directive } else { HighlightKind::Keyword });
        self.expect(if modern { LParen } else { LBracket }, "scope selector arguments")?;
        let selected = if modern && !feature {
            self.projected_target_list()?
        } else {
            let negate = feature && self.eat(Bang);
            let token = self.expect(Ident, "feature or target name")?;
            let name = &self.text[token.span.start..token.span.end];
            let selected = if feature {
                if !crate::target::valid_feature_name(name) { self.error(token.span, "Invalid feature name"); return Err(()); }
                self.os.is_none() || self.features.is_some_and(|f| f.contains(name)) != negate
            } else { self.selector_active(host) };
            if modern { self.expect(RParen, "`)` after scope selector argument")?; }
            self.expect(RBracket, "`]` after scope selector")?;
            selected
        };
        let checkpoint = (self.local_imports.len(), self.import_ranges.len(), self.inactive.len(), self.capacity_uses.len(), self.has_staging, self.local_bindings.len());
        let body = self.block()?;
        if selected { return Ok(ExprKind::Block(body)); }
        self.local_imports.truncate(checkpoint.0);
        self.import_ranges.truncate(checkpoint.1);
        self.inactive.truncate(checkpoint.2);
        self.capacity_uses.truncate(checkpoint.3);
        self.has_staging = checkpoint.4;
        self.local_bindings.truncate(checkpoint.5);
        self.inactive.push(self.finish(start));
        Ok(ExprKind::Block(Block { stmts: vec![], tail: Option::None, span: body.span }))
    }

    fn lexical_selector(&self) -> bool {
        self.at(TokenKind::Hash) && (self.next_name_is(self.attribute_name_offset(), Word::Feature) || self.target_selector().is_some())
    }

    fn threaded_start(&self) -> bool {
        self.at(TokenKind::Hash) && self.next(2) == Some(TokenKind::LBracket)
            && self.tokens.get(self.at + 1).is_some_and(|t| {
                t.kind == TokenKind::Ident && &self.text[t.span.start..t.span.end] == "threaded"
            })
    }

    // Lift the body before resolution. A worker has its own lexical scope,
    // and only the explicitly copied argument is a local in that scope.
    fn threaded_block(&mut self) -> Parse<Expr> {
        use TokenKind::{Comma, LBracket, RBracket};
        let start = self.bump().span;
        let marker = self.bump().span;
        self.mark(marker, HighlightKind::Macro);
        self.expect(LBracket, "`[` before thread destination")?;
        let target = self.expr(0)?;
        let mut payload = None;
        let (arg, input) = if self.eat(Comma) {
            let span = self.peek().span;
            let name = self.name()?;
            payload = if self.eat(TokenKind::Colon) { Some(self.ty()?) } else {
                self.capture_types.iter().rev().find(|(n, _)| n == &name).and_then(|(_, ty)| ty.clone())
            };
            let value = Expr { kind: ExprKind::Path(vec![name.clone()]), span };
            (name, value)
        } else {
            ("$unused".into(), Expr { kind: ExprKind::Int(0), span: marker })
        };
        self.expect(RBracket, "`]` after destination and optional copied variable")?;
        let header = self.finish(start);
        let mut body = self.block()?;
        let span = self.finish(start);
        if body.tail.is_none() {
            body.tail = Some(Box::new(Expr { kind: ExprKind::Int(0), span: body.span }));
        }
        let ty = Type { kind: TypeKind::Named(vec!["u64".into()]), span: marker };
        let id = ThreadArtifactId { file: start.file, start: start.start, ordinal: self.local_imports.len() };
        let worker = format!("$threaded_{}_{}_{}", id.file, id.start, id.ordinal);
        let copied = payload.filter(|t| !matches!(&t.kind, TypeKind::Named(p) if p == &["u64"]));
        let mut param = Param { name: arg, mutable: false, ty: ty.clone(), span: input.span };
        if let Some(data) = &copied {
            let local = std::mem::replace(&mut param.name, "$payload".into());
            param.ty = Type { kind: TypeKind::Pointer { mutable: false, inner: Box::new(data.clone()) }, span: header };
            let ptr = Expr { kind: ExprKind::Path(vec![param.name.clone()]), span: header };
            body.stmts.insert(0, Stmt { span: header, kind: StmtKind::Let {
                name: local, mutable: false, ty: None,
                init: Some(Expr { kind: ExprKind::Unary(UnOp::Deref, Box::new(ptr)), span: header }),
            }});
        }
        self.local_imports.push(Item {
            visibility: Visibility::Private, span,
            kind: ItemKind::Function(Function {
                origin: FunctionOrigin::ThreadWorker(id),
                name: worker.clone(), kind: FunctionKind::Runtime, allocation: AllocationEffect::Free,
                header, generics: vec![], copy_generics: vec![], value_params: vec![],
                trait_bound: None, second_trait_bound: None, ffi: None, foreign: None,
                params: vec![param.clone()],
                ret: Some(ty), requires: vec![], ensures: vec![], permissions: None,
                cost: None, async_contract: None, runtime_requirement: None, body: Arc::new(body),
            }),
        });
        let path = |name: &str| Expr {
            kind: ExprKind::Path(vec!["std".into(), "thread".into(), name.into()]), span: header
        };
        let call = |name: &str, args: Vec<Expr>| Expr {
            kind: ExprKind::Call(Box::new(path(name)), args, AllocationEffect::Free), span
        };
        let key = match &target.kind {
            ExprKind::Text(_) => call("destination", vec![target]),
            ExprKind::Path(p) if p == &["Thread", "Main"] =>
                call("destination", vec![Expr { kind: ExprKind::Text("Main".into()), span: target.span }]),
            _ => Expr { span: target.span, kind: ExprKind::Method(
                Box::new(target), "id".into(), vec![], AllocationEffect::Free) },
        };
        let callback = Expr { kind: ExprKind::Path(vec![worker.clone()]), span: header };
        let Some(data) = copied else { return Ok(call("dispatch", vec![key, callback, input])); };
        // Only the private, generated bridge may copy a native Hue layout.
        // Size and source type come from the same AST, never caller-provided bytes.
        let bridge = format!("{worker}_copy");
        let ident = |name:&str| Expr { kind: ExprKind::Path(vec![name.into()]), span: header };
        let effect = |name:&str, parameter:&str| Expr {
            kind: ExprKind::Call(Box::new(ident(name)), vec![ident(parameter)], AllocationEffect::Free), span: header
        };
        let named = |name:&str| Type { kind: TypeKind::Named(vec![name.into()]), span: header };
        let formal = |name:&str, ty:Type| Param { name:name.into(), ty, mutable:false, span:header };
        let function = Type { kind: TypeKind::Function {
            params: vec![param.ty.clone()], ret: Box::new(named("u64")), allocation: AllocationEffect::Free
        }, span:header };
        self.local_imports.push(Item {
            visibility: Visibility::Private, span:header,
            kind: ItemKind::Function(Function {
                origin: FunctionOrigin::ThreadCopyBridge(id),
                name: bridge.clone(), kind: FunctionKind::Runtime, allocation: AllocationEffect::Free,
                header, generics: vec![], copy_generics: vec![], value_params: vec![], trait_bound: None, second_trait_bound: None,
                ffi: Some(FfiInterface { symbol:Some("hue_std_thread_dispatch_copy".into()), ..Default::default() }),
                foreign: Some(ForeignDeclaration { trust: None, contract:true }),
                params: vec![formal("key",named("u64")),formal("block",function),formal("input",param.ty),formal("size",named("usize"))],
                ret: Some(named("u8")), requires: vec![], ensures: vec![],
                permissions: Some(Box::new(PermissionClause { entries:vec![effect("Dispatch","block"),effect("Read","input")], span:header })),
                cost: None, async_contract: None, runtime_requirement: None,
                body: Arc::new(Block { stmts:vec![], tail:None, span:header }),
            }),
        });
        let address = Expr { span:input.span, kind:ExprKind::Unary(UnOp::Addr,Box::new(input)) };
        let size = Expr { span:header, kind:ExprKind::Layout(LayoutQuery::Size,Box::new(data)) };
        Ok(Expr { kind:ExprKind::Call(Box::new(ident(&bridge)),vec![key,callback,address,size],AllocationEffect::Free),span })
    }

    fn prefix(&mut self) -> Parse<Expr> {
        use TokenKind::*;
        let start = self.peek().span;
        let kind = match self.peek().kind {
            Integer => ExprKind::Int(self.integer()?),
            Float => self.floating()?,
            Char | Text => self.literal()?,
            Hash if self.threaded_start() => return self.threaded_block(),
            Hash if self.lexical_selector() => self.feature_block()?,
            Hash => {
                self.has_staging = true;
                self.bump();
                if self.at(If) {
                    self.if_kind(true)?
                } else if self.at(Match) {
                    self.staged_match()?
                } else if self.at(LBrace) {
                    ExprKind::ComptimeBlock(self.block()?)
                } else if self.stage_path_starts() {
                    let path = self.path()?;
                    let name_span = self.previous;
                    let marked = self.eat(At);
                    let form = if self.at(LBracket) {
                        self.mark(name_span, HighlightKind::Macro);
                        StageInvocationForm::Macro
                    } else {
                        self.mark(name_span, HighlightKind::Function);
                        StageInvocationForm::Function(AllocationEffect::from_marker(marked))
                    };
                    let open = self.peek().span;
                    let args = if self.at(LBracket) && self.next(1) == Some(Colon) {
                        self.bump();
                        self.bump();
                        let args = self.token_group(Delimiter::Brace)?;
                        self.expect(RBracket, "`]` after staged arguments")?;
                        args
                    } else {
                        let delimiter = if form == StageInvocationForm::Macro {
                            Delimiter::Bracket
                        } else {
                            Delimiter::Parenthesis
                        };
                        self.token_group(delimiter)?
                    };
                    let argument_imports = if form == StageInvocationForm::Macro {
                        Vec::new()
                    } else {
                        self.import_scopes.clone()
                    };
                    ExprKind::StageInvoke { path, args, form, name_span, arguments_span: self.finish(open), argument_imports }
                } else {
                    ExprKind::Comptime(Box::new(self.expr(10)?))
                }
            }
            Quote => {
                self.has_staging = true;
                self.bump();
                let tokens = self.token_group(Delimiter::Brace)?;
                let mut interpolations = Vec::new();
                self.quote_interpolations(&tokens, &mut interpolations)?;
                ExprKind::Quote(Quotation {
                    tokens,
                    interpolations,
                })
            }
            True => {
                self.bump();
                ExprKind::Bool(true)
            }
            False => {
                self.bump();
                ExprKind::Bool(false)
            }
            None => {
                self.bump();
                ExprKind::None
            }
            Await => {
                self.bump_as(HighlightKind::Keyword);
                ExprKind::Await(Box::new(self.expr(10)?))
            }
            Ident if self.trusted_c_start(LParen) => ExprKind::InlineC(Box::new(self.inline_c()?)),
            Ident => {
                let path = self.path_prefix(true)?;
                let name_span = self.previous;
                if !self.at(PathSep)
                    && let Some(highlighting) = &mut self.highlighting
                    && (path.len() == 2 || path.len() == 3 && path[0] == "self")
                {
                    highlighting
                        .variant_paths
                        .push((self.tokens[self.at - 3].span, name_span));
                }
                // Explicit and comma-delimited fields are unambiguous. A lone
                // shorthand field cannot consume a control-flow header's block.
                if self.at(LParen) && matches!(path.as_slice(),[name] if matches!(name.as_str(),"target_os"|"target_arch"|"target_abi"|"target_feature"|"target_hosted"|"target_shader_backend")){
                    self.mark(name_span,HighlightKind::Function);
                    self.target_property_query(&path[0],name_span)?
                } else if self.eat(PathSep) {
                    if matches!(path.as_slice(), [name] if is_layout_query_name(name))
                    {
                        self.mark(name_span, HighlightKind::Function);
                        self.layout_query(&path[0])?
                    } else {
                        self.mark(name_span, HighlightKind::Type);
                        self.trait_method_path(path)?
                    }
                } else if self.at(Lt)
                    && self.lookahead_kind(1) == Some(Integer)
                    && self.lookahead_kind(2) == Some(Gt)
                    && self.lookahead_kind(3) == Some(PathSep)
                {
                    self.mark(name_span, HighlightKind::Type);
                    self.bump();
                    self.capacity_constructor_path(path)?
                } else if self.at(LBrace)
                    && self
                        .tokens
                        .get(self.at + 1)
                        .is_some_and(|token| token.kind == Ident)
                    && self.tokens.get(self.at + 2).is_some_and(|token|
                        matches!(token.kind,Colon|Comma) || token.kind==RBrace && !self.record_header)
                {
                    self.mark(name_span, HighlightKind::Type);
                    self.bump();
                    let fields = self.list(RBrace, "`}` after record fields", |p| {
                        let span = p.peek().span;
                        let name = p.name_as(HighlightKind::Property)?;
                        let value = if p.eat(Colon) {
                            p.expr_context(false)?
                        } else if p.at(Comma) || p.at(RBrace) {
                            let path = p.import_scopes.iter().rev().find_map(|scope|scope.get(&name))
                                .map(|(alias,_)| vec![alias.clone()]).unwrap_or_else(||vec![name.clone()]);
                            Expr { kind: ExprKind::Path(path), span }
                        } else {
                            p.error(p.peek().span,"Expected `:` or a delimiter after shorthand field");
                            return Err(());
                        };
                        Ok(FieldInit { name, span, value })
                    })?;
                    ExprKind::Record(path, fields)
                } else {
                    if self.at(LParen) || self.at(At) && self.next(1) == Some(LParen) {
                        self.mark(name_span, HighlightKind::Function);
                    }
                    if let Some(highlighting) = &mut self.highlighting {
                        match path.as_slice() {
                            [_] => highlighting.values.push((name_span, false)),
                            [root, _] if root == "self" => {
                                highlighting.values.push((name_span, true))
                            }
                            _ => {}
                        }
                    }
                    ExprKind::Path(path)
                }
            }
            LParen if self.arrow_closure_starts() => self.arrow_closure()?,
            LParen => {
                self.bump();
                if self.eat(RParen) {
                    ExprKind::Unit
                } else {
                    let mut expr = self.expr_context(false)?;
                    if self.eat(Comma) {
                        let mut items = vec![expr];
                        items.extend(self.list(RParen, "`)` after tuple values", |p| p.expr_context(false))?);
                        ExprKind::Tuple(items)
                    } else {
                        self.expect(RParen, "`)` after expression")?;
                        expr.span = self.finish(start);
                        return Ok(expr);
                    }
                }
            }
            LBracket => {
                self.bump();
                if self.at(Ident) && self.next(1) == Some(Semi) {
                    let value = self.name()?;
                    self.bump();
                    let count = self.expr(0)?;
                    self.expect(RBracket, "`]` after repeated local")?;
                    ExprKind::RepeatLocal(value, Box::new(count))
                } else {
                    ExprKind::Array(self.list(RBracket, "`]` after array elements", |p| p.expr_context(false))?)
                }
            }
            For => {
                self.bump();
                let binder = self.name()?;
                self.expect(In, "`in` after proof binder")?;
                let lo = Box::new(self.expr(0)?);
                self.expect(DotDot, "`..` between proof range bounds")?;
                let hi = Box::new(self.expr_context(true)?);
                self.expect(LBrace, "`{` before quantified predicate")?;
                let predicate = Box::new(self.expr_context(false)?);
                self.highlight_local(&binder, predicate.span);
                self.expect(RBrace, "`}` after quantified predicate")?;
                ExprKind::Quantified {
                    binder,
                    start: lo,
                    end: hi,
                    predicate,
                }
            }
            LBrace => ExprKind::Block(self.block()?),
            Match => {
                self.bump();
                let value = Box::new(self.expr_context(true)?);
                self.expect(LBrace, "`{` before match arms")?;
                let arms = self.list(RBrace, "`}` after match arms", |p| {
                    let span = p.peek().span;
                    let pattern = p.match_pattern()?;
                    p.expect(FatArrow, "`=>` after match pattern")?;
                    let value = p.expr_context(false)?;
                    if let MatchPattern::Some(name) = &pattern {
                        p.highlight_local(name, value.span);
                    }
                    if let MatchPattern::Variant { payload, .. } = &pattern {
                        for name in payload.bindings() {
                            p.highlight_local(name, value.span);
                        }
                    }
                    Ok(MatchArm {
                        pattern,
                        span,
                        value,
                    })
                })?;
                ExprKind::Match(value, arms)
            }
            If => self.if_kind(false)?,
            At => {
                self.bump();
                if self.eat(LBracket) {
                    ExprKind::HeapArray(self.list(
                        RBracket,
                        "`]` after heap array elements",
                        |p| p.expr(0),
                    )?)
                } else {
                    ExprKind::Unary(UnOp::Alloc, Box::new(self.expr(10)?))
                }
            }
            Minus | Bang | Tilde | Amp | Star | Caret => {
                let op = match self.bump().kind {
                    Minus => UnOp::Neg,
                    Bang => UnOp::Not,
                    Tilde => UnOp::Destroy,
                    Amp if self.eat(Mut) => UnOp::AddrMut,
                    Amp => UnOp::Addr,
                    Caret if self.eat(Mut) => UnOp::RawAddrMut,
                    Caret => UnOp::RawAddr,
                    Star => UnOp::Deref,
                    _ => unreachable!("only unary operators are dispatched here"),
                };
                ExprKind::Unary(op, Box::new(self.expr(10)?))
            }
            token => {
                if token != Invalid {
                    self.error(start, "Expected an expression");
                }
                return Err(());
            }
        };
        Ok(Expr {
            kind,
            span: self.finish(start),
        })
    }
}

enum Infix {
    Binary(BinOp),
    Assign(AssignOp),
    Implies,
}

fn infix(token: TokenKind) -> Option<(u8, u8, Infix)> {
    use TokenKind::*;
    let (power, op) = match token {
        Eq => (1, Infix::Assign(AssignOp::Set)),
        AddEq => (1, Infix::Assign(AssignOp::Add)),
        SubEq => (1, Infix::Assign(AssignOp::Sub)),
        MulEq => (1, Infix::Assign(AssignOp::Mul)),
        DivEq => (1, Infix::Assign(AssignOp::Div)),
        RemEq => (1, Infix::Assign(AssignOp::Rem)),
        Coalesce => (2, Infix::Binary(BinOp::Coalesce)),
        Or => (4, Infix::Binary(BinOp::Or)),
        And => (5, Infix::Binary(BinOp::And)),
        EqEq => (EQUALITY_PRECEDENCE, Infix::Binary(BinOp::Eq)),
        Ne => (EQUALITY_PRECEDENCE, Infix::Binary(BinOp::Ne)),
        Lt => (7, Infix::Binary(BinOp::Lt)),
        Le => (7, Infix::Binary(BinOp::Le)),
        Gt => (7, Infix::Binary(BinOp::Gt)),
        Ge => (7, Infix::Binary(BinOp::Ge)),
        Plus => (8, Infix::Binary(BinOp::Add)),
        Minus => (8, Infix::Binary(BinOp::Sub)),
        Star => (9, Infix::Binary(BinOp::Mul)),
        Slash => (9, Infix::Binary(BinOp::Div)),
        Percent => (9, Infix::Binary(BinOp::Rem)),
        _ => return Option::None,
    };
    let right = if power <= 2 { power } else { power + 1 };
    Some((power, right, op))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_visibility_is_distinct_from_native_export() {
        let (module, diagnostics) = parse(
            0,
            "pub struct Vec3 { pub x: f32, pkg y: f32, z: f32 }
            pub use math::Vec3 as Vector;
            pub ffi export fn entry() {}
            ffi fn callback() {}",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        assert_eq!(module.items.len(), 4);
        assert_eq!(module.items[0].visibility, Visibility::Export);
        assert_eq!(module.items[1].visibility, Visibility::Export);
        assert_eq!(module.items[2].visibility, Visibility::Export);
        assert_eq!(module.items[3].visibility, Visibility::Private);

        for obsolete in [
            "export fn old() {}",
            "export use math::Vec3;",
            "pub struct V { export x: f32 }",
            "use math::Vec3; reexport Vec3;",
        ] {
            let (_, diagnostics) = parse(0, obsolete);
            assert!(!diagnostics.is_empty(), "accepted {obsolete}");
        }
    }

    #[test]
    fn parses_async_functions_await_precedence_and_proof_clauses() {
        let source = r#"
            #[requires(delay > 0)]
            pub async @fn compute(delay: u64) -> i32
                inv: [delay > 0]
                inv cancel: [delay < 10, delay != 7]
                ens: [result > 0]
            { await jobs::start@(delay) + 1 }

            fn async(suspend: i32, cancel: i32) -> i32 { suspend + cancel }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let [task, ordinary] = module.items.as_slice() else {
            panic!("expected two functions");
        };
        assert_eq!(task.visibility, Visibility::Export);
        let (ItemKind::Function(task), ItemKind::Function(ordinary)) = (&task.kind, &ordinary.kind)
        else {
            panic!("expected two functions");
        };
        let contract = task.async_contract.as_ref().expect("async declaration");
        assert_eq!(task.allocation, AllocationEffect::MayAllocate);
        assert_eq!(task.requires.len(), 1);
        assert_eq!(task.ensures.len(), 1);
        assert_eq!(contract.suspend.len(), 1);
        assert_eq!(contract.cancel.len(), 2);
        let ExprKind::Binary(BinOp::Add, awaited, _) = &task.body.tail.as_ref().unwrap().kind
        else {
            panic!("addition should bind outside await");
        };
        assert!(matches!(&awaited.kind, ExprKind::Await(operand)
            if matches!(&operand.kind, ExprKind::Call(_, _, AllocationEffect::MayAllocate))));
        assert_eq!(ordinary.name, "async");
        assert!(ordinary.async_contract.is_none());
    }

    #[test]
    fn rejects_async_only_clauses_on_synchronous_functions() {
        for source in [
            "fn plain() inv: [true] {}",
            "fn plain() inv cancel: [true] {}",
        ] {
            let (_, diagnostics) = parse(0, source);
            assert!(
                diagnostics.iter().any(|diagnostic| diagnostic
                    .message
                    .contains("This invariant checkpoint requires an async function")),
                "{diagnostics:?}"
            );
        }
    }

    #[test]
    fn parses_generic_enums_and_destructuring() {
        let source = r#"
            enum Empty {}
            enum Event<T> { Quit, Damage(T), Move { x: T, y: T } }
            fn step(event: Event<i32>) -> i32 {
                match event {
                    Event::Quit => 0,
                    Event::Damage(value) => value,
                    Event::Move { x, y: _ } => x,
                }
            }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let [empty, event, step] = module.items.as_slice() else {
            panic!("expected two enums and a function");
        };
        assert!(matches!(&empty.kind, ItemKind::Enum(decl) if decl.variants.is_empty()));
        let ItemKind::Enum(event) = &event.kind else {
            panic!("expected enum");
        };
        assert_eq!(event.generics, ["T"]);
        assert_eq!(event.variants[0].form, VariantForm::Unit);
        assert_eq!(event.variants[1].form, VariantForm::Tuple);
        assert_eq!(event.variants[1].fields[0].name, "0");
        assert_eq!(event.variants[2].form, VariantForm::Named);
        assert_eq!(event.variants[2].fields[0].name, "x");
        assert_eq!(event.variants[2].fields[1].name, "y");
        let ItemKind::Function(step) = &step.kind else {
            panic!("expected function");
        };
        let ExprKind::Match(_, arms) = &step.body.tail.as_ref().unwrap().kind else {
            panic!("expected match");
        };
        assert!(matches!(
            &arms[0].pattern,
            MatchPattern::Variant { path, payload: VariantPattern::Unit }
                if path == &["Event", "Quit"]
        ));
        assert!(matches!(
            &arms[1].pattern,
            MatchPattern::Variant { payload: VariantPattern::Tuple(parts), .. }
                if parts == &[PayloadPattern::Bind("value".into())]
        ));
        assert!(matches!(
            &arms[2].pattern,
            MatchPattern::Variant { payload: VariantPattern::Named(fields), .. }
                if fields[0].pattern == PayloadPattern::Bind("x".into())
                    && fields[1].pattern == PayloadPattern::Wildcard
        ));
    }

    #[test]
    fn parses_variant_tests_as_contextual_equality_operators() {
        let (value, diagnostics) = parse_expression(0, "event is Event::Quit && is");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(matches!(
            value.unwrap().kind,
            ExprKind::Binary(BinOp::And, left, right)
                if matches!(&left.kind, ExprKind::IsVariant(_, path) if path == &["Event", "Quit"])
                    && matches!(&right.kind, ExprKind::Path(path) if path == &["is"])
        ));
        let (_, diagnostics) = parse_expression(0, "value is Quit");
        assert!(
            diagnostics
                .iter()
                .any(|error| error.message.contains("Expected an enum variant"))
        );
        let (_, diagnostics) = parse_expression(0, "if value is Event::Quit {} else {}");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let (_, diagnostics) = parse(0, "fn test(enum: Event) -> bool { enum is Event::Quit }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn parses_variant_receiver_types_and_positional_projections() {
        let (module, diagnostics) = parse(
            0,
            "impl Magnitude for Event {
                fn magnitude(&self: Event::Damage) -> u32 { self.0 }
            }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Impl(decl) = &module.items[0].kind else {
            panic!("expected trait implementation");
        };
        let method = &decl.methods[0].function;
        assert!(matches!(
            &method.params[0].ty.kind,
            TypeKind::Pointer { mutable: false, inner }
                if matches!(&inner.kind, TypeKind::Named(path) if path == &["Event", "Damage"])
        ));
        assert!(matches!(
            &method.body.tail.as_ref().unwrap().kind,
            ExprKind::Field(_, member, _) if member == "0"
        ));

        let (prefixed, errors) = parse_type(0, "pkg::messages::Event<i32>::Damage");
        assert!(errors.is_empty(), "{errors:?}");
        let (suffixed, errors) = parse_type(0, "pkg::messages::Event::Damage<i32>");
        assert!(errors.is_empty(), "{errors:?}");
        let TypeKind::Generic(prefix_path, prefix_args) = prefixed.unwrap().kind else {
            panic!("expected a generic variant path");
        };
        let TypeKind::Generic(suffix_path, suffix_args) = suffixed.unwrap().kind else {
            panic!("expected a generic variant path");
        };
        assert_eq!(prefix_path, ["pkg", "messages", "Event", "Damage"]);
        assert_eq!(prefix_path, suffix_path);
        assert_eq!(prefix_args[0].kind, suffix_args[0].kind);
    }

    #[test]
    fn parses_finite_float_literals_without_consuming_range_or_projection_dots() {
        for (source, value) in [("1.25", 1.25_f64), ("2e-1", 0.2), ("1_0.5_2E+2", 1052.0)] {
            let (expression, errors) = parse_expression(0, source);
            assert!(errors.is_empty(), "{errors:?}");
            assert_eq!(
                expression.unwrap().kind,
                ExprKind::Float {
                    single: (value as f32).to_bits(),
                    double: value.to_bits(),
                    decimal: source.replace('_', "")
                }
            );
        }
        let (expression, errors) = parse_expression(0, "1.0000000596046448");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(matches!(
            expression.unwrap().kind,
            ExprKind::Float { single, double, .. }
                if single == 1.0_f32.to_bits() + 1 && (f64::from_bits(double) as f32) == 1.0_f32
        ));
        for source in ["1e+"] {
            let (_, errors) = parse_expression(0, source);
            assert!(
                errors
                    .iter()
                    .any(|error| error.message.contains("finite floating-point literal"))
            );
        }
        let (tokens, errors) = lex(0, "0..1");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            tokens.iter().map(|token| token.kind).collect::<Vec<_>>(),
            [
                TokenKind::Integer,
                TokenKind::DotDot,
                TokenKind::Integer,
                TokenKind::Eof
            ]
        );
        let (expression, errors) = parse_expression(0, "1.field");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(matches!(
            expression.unwrap().kind,
            ExprKind::Field(inner, name, _) if inner.kind == ExprKind::Int(1) && name == "field"
        ));
        let (expression, errors) = parse_expression(0, "pair.0.1");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(matches!(
            expression.unwrap().kind,
            ExprKind::Field(inner, name, _)
                if name == "1" && matches!(&inner.kind, ExprKind::Field(_, first, _) if first == "0")
        ));
    }

    #[test]
    fn parses_product_values_types_and_destructuring_without_changing_grouping() {
        let (module, errors) = parse(
            0,
            "fn test(pair: (i32, bool), point: Point) -> (i32, i32) {
                let (value, _) = pair;
                let Point { x, y: height }: Point = point;
                let (): () = ();
                let (one,) = (value,);
                ((one), height)
            }",
        );
        assert!(errors.is_empty(), "{errors:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!("expected function");
        };
        assert!(
            matches!(&function.params[0].ty.kind, TypeKind::Tuple(fields) if fields.len() == 2)
        );
        let [pair, point, unit, one] = function.body.stmts.as_slice() else {
            panic!("expected four bindings");
        };
        assert!(matches!(
            &pair.kind,
            StmtKind::LetDestructure { pattern: ProductPattern::Tuple(items), .. }
                if items == &[PayloadPattern::Bind("value".into()), PayloadPattern::Wildcard]
        ));
        assert!(matches!(
            &point.kind,
            StmtKind::LetDestructure { pattern: ProductPattern::Record(path, fields), ty: Some(_), .. }
                if path == &["Point"] && fields[1].pattern == PayloadPattern::Bind("height".into())
        ));
        assert!(matches!(
            &unit.kind,
            StmtKind::LetDestructure { pattern: ProductPattern::Tuple(items), init, .. }
                if items.is_empty() && init.kind == ExprKind::Unit
        ));
        assert!(matches!(
            &one.kind,
            StmtKind::LetDestructure { init, .. }
                if matches!(&init.kind, ExprKind::Tuple(items) if items.len() == 1)
        ));
        assert!(matches!(
            &function.body.tail.as_ref().unwrap().kind,
            ExprKind::Tuple(items)
                if matches!(&items[0].kind, ExprKind::Path(path) if path == &["one"])
        ));
        let (_, errors) = parse(0, "fn invalid() { let mut (value,) = (1,); }");
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("cannot be `mut`"))
        );
    }

    #[test]
    fn parses_c_imports_blocks_and_a_trusted_ffi_interface() {
        let source = r#"
            use C "vendor/image.c";
            use C "vendor/image.h";
            trusted C {
                #include <stdint.h>
                #define HUE_OPEN {
                static int32_t width() { /* } */ return '{'; }
            }
            trusted ffi fn image_width(img: ^Image) -> i32
                req: [ValidImage(img)] effects: [Read(img)];
            fn clear(color: &mut Color) {
                trusted C(color) effects: [Write(color)] { color->r = 0; }
                let after = 1;
            }
            fn mix(x: u32) -> u32 {
                return trusted C(x) -> u32 req: [x <= 255] ens: [result <= 255] effects: [] {
                    const char *s = "} \" {";
                    return s[0] ? x ^ (x >> 16) : 0;
                };
            }
        "#;
        let (tokens, lex_errors) = lex(7, source);
        assert!(lex_errors.is_empty(), "{lex_errors:?}");
        assert_eq!(
            tokens
                .iter()
                .filter(|token| token.kind == TokenKind::CBody)
                .count(),
            3
        );
        let (module, errors) = parse_tokens(&tokens, source);
        assert!(errors.is_empty(), "{errors:?}");
        let [
            implementation,
            header,
            support,
            declaration,
            statement,
            expression,
        ] = module.items.as_slice()
        else {
            panic!("Expected six module items");
        };
        assert!(
            matches!(&implementation.kind, ItemKind::CImport { path, .. } if path == "vendor/image.c")
        );
        assert!(matches!(&header.kind, ItemKind::CImport { path, .. } if path == "vendor/image.h"));
        let ItemKind::CSource(support) = &support.kind else {
            panic!("Expected file-scope C");
        };
        assert_eq!(support.text, source[support.span.start..support.span.end]);
        assert!(support.text.contains("#define HUE_OPEN {"));
        let ItemKind::Function(declaration) = &declaration.kind else {
            panic!("Expected a foreign declaration");
        };
        assert!(
            declaration
                .foreign
                .as_ref()
                .is_some_and(|foreign| foreign.contract)
        );
        assert_eq!(declaration.requires.len(), 1);
        assert_eq!(declaration.permissions.as_ref().unwrap().entries.len(), 1);
        let ItemKind::Function(statement) = &statement.kind else {
            panic!("Expected `clear`");
        };
        let [
            Stmt {
                kind: StmtKind::Expr(statement),
                ..
            },
            Stmt {
                kind: StmtKind::Let { .. },
                ..
            },
        ] = statement.body.stmts.as_slice()
        else {
            panic!("Expected a C statement followed by a Hue statement");
        };
        assert!(
            matches!(&statement.kind, ExprKind::InlineC(c) if c.captures == ["color"] && c.ret.is_none())
        );
        let ItemKind::Function(expression) = &expression.kind else {
            panic!("Expected `mix`");
        };
        let [
            Stmt {
                kind: StmtKind::Return(Some(expression)),
                ..
            },
        ] = expression.body.stmts.as_slice()
        else {
            panic!("Expected a return expression");
        };
        let ExprKind::InlineC(c) = &expression.kind else {
            panic!("Expected inline C");
        };
        assert_eq!(c.captures, ["x"]);
        assert!(c.ret.is_some());
        assert_eq!((c.requires.len(), c.ensures.len()), (1, 1));
        assert!(c.permissions.as_ref().unwrap().entries.is_empty());
        assert!(c.source.text.contains("x ^ (x >> 16)"));
        assert_eq!(c.source.span.file, 7);
    }

    #[test]
    fn parses_c_configuration_as_compiler_directives() {
        let (module, errors) = parse(
            0,
            r#"
            #[c_include("include")]
            #[c_define("COUNT=3")]
            #[c_library_path("lib")]
            fn main() {}
            "#,
        );
        assert!(errors.is_empty(), "{errors:?}");
        let directives = module.items.iter().filter_map(|item| match &item.kind {
            ItemKind::Directive(directive) => Some(directive.name.as_str()),
            _ => None,
        });
        assert!(directives.eq(["c_include", "c_define", "c_library_path"]));
    }

    #[test]
    fn raw_c_scanner_respects_splices_comments_and_digraphs() {
        let source = concat!(
            "trusted C {\r\n",
            "    // continued comment \\\r\n    }\r\n",
            "    static int f(void) <% return '}' /* { */; %>\r\n",
            "}\r\nfn following() {}\r\n",
        );
        let (module, errors) = parse(0, source);
        assert!(errors.is_empty(), "{errors:?}");
        let [c, following] = module.items.as_slice() else {
            panic!("Expected two items");
        };
        assert!(matches!(&c.kind, ItemKind::CSource(c) if c.text.ends_with("%>\r\n")));
        assert!(matches!(&following.kind, ItemKind::Function(f) if f.name == "following"));
    }

    #[test]
    fn rejects_unterminated_c_and_nonlocal_captures() {
        let (_, lexical) = lex(0, "trusted C { /* } */ int f(void) { return 1; }");
        assert!(lexical.iter().any(|error| error.code == "HUE-L004"));
        for source in [
            "fn f() { trusted C(x, x) {} }",
            "fn f() { trusted C(x.field) {} }",
            "fn f() { trusted C() effects: [] effects: [] {} }",
            "trusted ffi fn f() abi: Rust;",
            "trusted ffi fn f() abi: \"C\";",
        ] {
            assert!(!parse(0, source).1.is_empty(), "{source}");
        }
    }

    #[test]
    fn parses_nested_slice_ranges_and_an_element_index() {
        let (module, diagnostics) = parse(0, "fn sample() { data[0..3][1..2][0] }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!("Expected a function");
        };
        let ExprKind::Index(base, index) = &function.body.tail.as_ref().unwrap().kind else {
            panic!("Expected indexing after the slice ranges");
        };
        assert!(matches!(index.kind, ExprKind::Int(0)));
        let ExprKind::Subslice { base, start, end } = &base.kind else {
            panic!("Expected the outer slice range");
        };
        assert!(matches!(start.kind, ExprKind::Int(1)));
        assert!(matches!(end.kind, ExprKind::Int(2)));
        assert!(matches!(base.kind, ExprKind::Subslice { .. }));
    }

    #[test]
    fn parses_ffi_groups_and_preserves_ffi_as_an_identifier() {
        let source = r#"
            use std::ffi::CInt;
            ffi {
                #[trust(scalar_noalloc)]
                pub fn sample() -> CInt;
            }
            struct ffi { value: CInt }
            fn make_sample() -> ffi { ffi { value: 1 } }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Ffi(declarations) = &module.items[1].kind else {
            panic!("Expected an FFI group");
        };
        let ItemKind::Function(declaration) = &declarations[0].kind else {
            panic!("Expected a function declaration");
        };
        assert!(declarations[0].visibility.is_exported());
        assert_eq!(declaration.name, "sample");
        assert!(matches!(
            &declaration.foreign,
            Some(ForeignDeclaration {
                trust: Some(_),
                contract: false
            })
        ));
        let ItemKind::Function(make_sample) = &module.items[3].kind else {
            panic!("Expected a function");
        };
        assert!(matches!(
            make_sample.body.tail.as_deref().map(|expr| &expr.kind),
            Some(ExprKind::Record(path, _)) if path == &["ffi"]
        ));
    }

    #[test]
    fn parses_standalone_ffi_declarations_with_visibility_effect_and_trust() {
        let source = r"
            pub ffi @fn imported() -> i32;
            #[trust(scalar_noalloc)]
            ffi fn checked() -> i32;
        ";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(module.items.len(), 2);

        let ItemKind::Function(imported) = &module.items[0].kind else {
            panic!("Expected an external function");
        };
        assert!(module.items[0].visibility.is_exported());
        assert_eq!(imported.allocation, AllocationEffect::MayAllocate);
        assert!(matches!(
            &imported.foreign,
            Some(ForeignDeclaration {
                trust: None,
                contract: false
            })
        ));

        let ItemKind::Function(checked) = &module.items[1].kind else {
            panic!("Expected an external function");
        };
        assert!(!module.items[1].visibility.is_exported());
        assert!(matches!(
            &checked.foreign,
            Some(ForeignDeclaration {
                trust: Some(_),
                contract: false
            })
        ));
    }

    #[test]
    fn ffi_keeps_library_abi_symbol_and_export_independent() {
        let source = r#"
            ffi fn cos(x: f64) -> f64;
            trusted ffi from "user32.dll" {
                abi: System;
                fn ShowWindow(hwnd: HWND, cmd: i32) -> i32
                    symbol: "ShowWindow" effects: [];
                fn as_c() abi: C;
            }
            ffi fn callback() {}
            pub ffi export fn on_ready() abi: System symbol: "ready" {}
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(default) = &module.items[0].kind else {
            panic!("Expected an imported function");
        };
        assert_eq!(default.ffi, Some(FfiInterface::default()));
        assert!(default.foreign.is_some());
        let ItemKind::Ffi(group) = &module.items[1].kind else {
            panic!("Expected an FFI group");
        };
        let ItemKind::Function(show) = &group[0].kind else {
            panic!("Expected a grouped import");
        };
        assert_eq!(
            show.ffi,
            Some(FfiInterface {
                abi: FfiAbi::System,
                library: Some("user32.dll".into()),
                symbol: Some("ShowWindow".into()),
                export: false,
                trusted_caller: false,
                thread_copy: None,
            })
        );
        assert!(show.foreign.as_ref().unwrap().contract);
        let ItemKind::Function(as_c) = &group[1].kind else {
            panic!("Expected a grouped import");
        };
        assert_eq!(as_c.ffi.as_ref().unwrap().abi, FfiAbi::C);
        let ItemKind::Function(callback) = &module.items[2].kind else {
            panic!("Expected a Hue-defined FFI function");
        };
        assert!(callback.foreign.is_none());
        assert!(!callback.ffi.as_ref().unwrap().export);
        let ItemKind::Function(export) = &module.items[3].kind else {
            panic!("Expected a Hue-defined export");
        };
        assert!(export.foreign.is_none());
        assert!(module.items[3].visibility.is_exported());
        assert_eq!(
            export.ffi,
            Some(FfiInterface {
                abi: FfiAbi::System,
                library: None,
                symbol: Some("ready".into()),
                export: true,
                trusted_caller: false,
                thread_copy: None,
            })
        );
    }

    #[test]
    fn rejects_conflicting_ffi_forms_and_reserves_syscall() {
        for source in [
            "ffi export fn missing_body();",
            "trusted ffi fn verified_body() {}",
            "ffi from \"user32.dll\" { fn local() {} }",
            "ffi fn duplicate() abi: C abi: System;",
            "ffi fn duplicate() symbol: \"s\" symbol: \"t\";",
            "ffi fn untrusted() effects: [];",
            "extern fn obsolete();",
            "export fn obsolete() {}",
            "mod obsolete;",
            "mod obsolete { fn helper() {} }",
            "syscall fn write();",
            "fn syscall() {}",
        ] {
            assert!(!parse(0, source).1.is_empty(), "{source}");
        }
    }

    #[test]
    fn module_recovers_after_invalid_items_with_braced_blocks() {
        let source = r#"
            unexpected { @fn hidden(); }
            ffi from invalid { @fn rejected(); }
            ffi { @fn current(); }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert!(diagnostics[0].message.starts_with("Expected a function"));
        assert_eq!(
            diagnostics[1].message,
            "Expected a quoted library name after `from`"
        );

        assert_eq!(module.items.len(), 1);
        let ItemKind::Ffi(declarations) = &module.items[0].kind else {
            panic!("Expected an FFI group");
        };
        assert!(
            matches!(&declarations[0].kind, ItemKind::Function(function) if function.name == "current")
        );
    }

    #[test]
    fn parses_trait_bounds_and_preserves_copy_bounds() {
        let source = r"
            fn read<T: pkg::api::Read>(value: &T) { value.read(); }
            fn convert<T: api::Convert<Option<i32>>,>(value: &T) { value.convert(); }
            fn copy<T: Copy, U: Copy>(first: T, second: U) {}
            fn keyed<T: Read, U: Copy>(key: &T, value: U) -> U { value }
        ";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let function = |index: usize| {
            let ItemKind::Function(function) = &module.items[index].kind else {
                panic!("Expected a function");
            };
            function
        };
        assert_eq!(function(0).generics, ["T"]);
        assert!(function(0).copy_generics.is_empty());
        assert!(matches!(
            &function(0).trait_bound,
            Some(Type { kind: TypeKind::Named(path), .. }) if path == &["pkg", "api", "Read"]
        ));
        assert!(matches!(
            &function(1).trait_bound,
            Some(Type { kind: TypeKind::Generic(path, args), .. })
                if path == &["api", "Convert"] && matches!(args[0].kind, TypeKind::Option(_))
        ));
        assert_eq!(function(2).copy_generics, ["T", "U"]);
        assert!(function(2).trait_bound.is_none());

        assert_eq!(function(3).generics, ["T", "U"]);
        assert_eq!(function(3).copy_generics, ["U"]);
        assert!(function(3).trait_bound.is_some());

        let (pair,diagnostics)=parse(0,"fn f<T: Read,U: Write>(a:T,b:U) {}\n");
        assert!(diagnostics.is_empty(),"{diagnostics:?}");
        let ItemKind::Function(pair)=&pair.items[0].kind else{panic!("pair function");};
        assert!(pair.trait_bound.is_some()&&pair.second_trait_bound.is_some());
        for source in ["fn f<T: Read, U: Write,V: Other>() {}", "fn f<T: Copy, U: Read>() {}"] {
            let (_, diagnostics) = parse(0, source);
            assert!(
                diagnostics
                    .iter()
                    .any(|diag| diag.message.contains("interface bound must be first"))
            );
        }
    }

    #[test]
    fn parses_trait_arguments_only_after_path_separator() {
        let source = r"
            fn check() {
                pkg::io::Convert::<i32>::Transform::convert(&value);
                Convert::<Option<i32>,>::convert(&value);
                a::left < b::right;
            }
        ";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!()
        };
        let trait_path = |statement: &Stmt| {
            let StmtKind::Expr(expression) = &statement.kind else {
                panic!()
            };
            let ExprKind::Call(callee, _, _) = &expression.kind else {
                panic!()
            };
            let ExprKind::TraitMethodPath(path) = &callee.kind else {
                panic!()
            };
            path.clone()
        };
        let qualified = trait_path(&function.body.stmts[0]);
        assert_eq!(qualified.trait_path, ["pkg", "io", "Convert"]);
        assert_eq!(qualified.target.as_deref(), Some("Transform"));
        assert_eq!(qualified.method, "convert");
        assert!(
            matches!(qualified.arguments[0].kind, TypeKind::Named(ref name) if name == &["i32"])
        );

        let inferred_target = trait_path(&function.body.stmts[1]);
        assert_eq!(inferred_target.target, None);
        assert!(matches!(
            inferred_target.arguments[0].kind,
            TypeKind::Option(_)
        ));
        assert!(matches!(
            &function.body.stmts[2].kind,
            StmtKind::Expr(Expr {
                kind: ExprKind::Binary(BinOp::Lt, _, _),
                ..
            })
        ));
    }

    #[test]
    fn parses_declarative_macros_and_staged_invocation_token_trees() {
        let text = r#"
            pub macro query {
                ($a: type) => { Query::<$a>::new() }
                ($a: type, $b: type) => { Query::<($a, $b)>::new() }
                ($(($a: type)),*) => { $(#nested[$a]),* }
            }
            fn f() {
                let items = #pkg::query[Player, [Item; 3]];
                let staged = #(1 + 2);
                let block = #{ 3 };
            }
        "#;
        let (module, diagnostics) = parse(4, text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Macro(declaration) = &module.items[0].kind else {
            panic!()
        };
        assert!(module.items[0].visibility.is_exported());
        assert_eq!(declaration.name, "query");
        assert_eq!(declaration.arms.len(), 3);
        let pattern = &declaration.arms[2].pattern;
        assert!(matches!(
            pattern[0],
            TokenTree::Token {
                kind: TokenKind::Dollar,
                ..
            }
        ));
        let TokenTree::Group {
            delimiter: Delimiter::Parenthesis,
            children,
            span,
        } = &pattern[1]
        else {
            panic!()
        };
        assert!(matches!(
            children[0],
            TokenTree::Group {
                delimiter: Delimiter::Parenthesis,
                ..
            }
        ));
        assert_eq!(span.file, 4);
        assert_eq!(&text[span.start..span.end], "(($a: type))");
        let ItemKind::Function(function) = &module.items[1].kind else {
            panic!()
        };
        let StmtKind::Let {
            init: Some(invoke), ..
        } = &function.body.stmts[0].kind
        else {
            panic!()
        };
        let ExprKind::StageInvoke { path, args, form, .. } = &invoke.kind else {
            panic!()
        };
        assert_eq!(path, &["pkg", "query"]);
        assert_eq!(*form, StageInvocationForm::Macro);
        assert_eq!(args.len(), 3);
        assert!(matches!(
            args[2],
            TokenTree::Group {
                delimiter: Delimiter::Bracket,
                ..
            }
        ));
    }

    #[test]
    fn parses_macro_function_quotes_attributes_and_structs() {
        let text = r#"
            use std::syntax::*;
            pub macro fn query(types: ...TypeSyntax) -> ExprSyntax {
                let tuple = TypeSyntax::tuple(types);
                return quote { Query::<$(tuple)>::new() };
            }
            #[Identifiable]
            #[script(game::player)]
            #[derive(Copy, Clone)]
            pub struct Player { pub health: i32, }
        "#;
        let (module, diagnostics) = parse(0, text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Use { path, .. } = &module.items[0].kind else {
            panic!()
        };
        assert_eq!(path, &["std", "syntax", "*"]);
        let ItemKind::MacroFunction(mac) = &module.items[1].kind else {
            panic!()
        };
        assert!(mac.params[0].variadic);
        let StmtKind::Return(Some(value)) = &mac.body.stmts[1].kind else {
            panic!()
        };
        let ExprKind::Quote(quotation) = &value.kind else {
            panic!()
        };
        assert_eq!(quotation.interpolations.len(), 1);
        assert!(
            matches!(&quotation.interpolations[0].expression.kind, ExprKind::Path(path) if path == &["tuple"])
        );
        let ItemKind::Attributed { attributes, item } = &module.items[2].kind else {
            panic!()
        };
        assert_eq!(attributes.len(), 3);
        assert!(attributes[0].arguments.is_none());
        assert_eq!(attributes[2].path, &["derive"]);
        assert_eq!(attributes[2].arguments.as_ref().unwrap().len(), 3);
        let ItemKind::Struct(declaration) = &item.kind else {
            panic!()
        };
        assert_eq!(declaration.fields[0].name, "health");
        assert!(declaration.fields[0].visibility.is_exported());
    }

    #[test]
    fn parses_record_serialization_settings_and_keeps_field_spans() {
        let text = r#"
            struct Player {
                #[serialize(rename("life\u{2D}total"))]
                pub health: i32,
                #[serialize(skip)]
                scratch: bool,
                #[serialize(rename(""))]
                empty: i32,
                gold: i32,
            }
        "#;
        let (module, diagnostics) = parse(8, text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Struct(record) = &module.items[0].kind else {
            panic!("expected record")
        };
        let [health, scratch, empty, gold] = record.fields.as_slice() else {
            panic!("expected four fields")
        };
        assert_eq!(&text[health.span.start..health.span.end], "pub health: i32");
        assert!(matches!(
            &health.serialization,
            Some(FieldSerialization::Rename { name, span })
                if name == "life-total" && span.file == 8
        ));
        assert!(matches!(
            scratch.serialization,
            Some(FieldSerialization::Skip(span))
                if &text[span.start..span.end] == "#[serialize(skip)]"
        ));
        assert!(matches!(
            &empty.serialization,
            Some(FieldSerialization::Rename { name, .. }) if name.is_empty()
        ));
        assert_eq!(gold.serialization, None);
    }

    #[test]
    fn rejects_invalid_record_serialization_settings() {
        for (source, message) in [
            (
                "#[serialize(skip)] struct Player { hp: i32 }",
                "must precede a record field",
            ),
            (
                r#"struct Player { #[serialize(skip)] #[serialize(rename("hp"))] hp: i32 }"#,
                "accepts only one",
            ),
            (
                r#"struct Player { #[serialize(rename(hp))] hp: i32 }"#,
                "with a string literal",
            ),
            (
                "struct Player { #[serialize(unknown)] hp: i32 }",
                "Expected skip or rename",
            ),
            (
                "struct Player { #[other(skip)] hp: i32 }",
                "Record fields accept the #[serialize(...)] directive",
            ),
        ] {
            let (_, diagnostics) = parse(0, source);
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.message.contains(message)),
                "{source}: {diagnostics:?}"
            );
        }
    }

    #[test]
    fn fragment_parsing_checks_the_whole_input_and_keeps_original_offsets() {
        assert!(parse_type(0, "Option<[i32; 3]>").0.is_some());
        assert!(parse_type(0, "i32 trailing").0.is_none());
        assert!(parse_expression(0, "1 + 2 trailing").0.is_none());
        let text = "ignored . first, (2 + 3) . ignored";
        let start = text.find("first").unwrap();
        let end = text.rfind(" .").unwrap();
        let (arguments, diagnostics) = parse_call_arguments_range(7, text, start, end);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let arguments = arguments.unwrap();
        assert_eq!(
            arguments[0].span,
            Span::new(7, start, start + "first".len())
        );
        assert_eq!(
            &text[arguments[1].span.start..arguments[1].span.end],
            "(2 + 3)"
        );
        let (expression, diagnostics) = parse_expression_range(7, text, start, end);
        assert!(expression.is_none());
        assert_eq!(diagnostics[0].span.start, start + "first".len());
    }

    #[test]
    fn parses_half_open_quantifier_with_nested_predicates() {
        let source =
            "#[requires(true && for j in 0..items.len() { for k in 0..j { items[k] > 0 } })]
            fn count(items: &[i32]) {}";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!()
        };
        let ExprKind::Binary(BinOp::And, _, clause) = &function.requires[0].kind else {
            panic!()
        };
        let ExprKind::Quantified {
            binder,
            start,
            end,
            predicate,
        } = &clause.kind
        else {
            panic!()
        };
        assert_eq!(binder, "j");
        assert!(matches!(start.kind, ExprKind::Int(0)));
        assert!(matches!(end.kind, ExprKind::Method(_, ref name, _, _) if name == "len"));
        assert!(matches!(predicate.kind, ExprKind::Quantified { ref binder, .. } if binder == "k"));

        let (module, diagnostics) = parse(0, "fn f() { for j in 0..2 {} }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!("expected function")
        };
        assert!(matches!(
            function.body.stmts[0].kind,
            StmtKind::ForRange { .. }
        ));
    }

    #[test]
    fn lex_tracks_utf8_errors_and_nested_comments() {
        let (tokens, diagnostics) = lex(3, "/*a /*b*/ c*/ cafÃ©");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(tokens[0].kind, TokenKind::Ident);
        assert_eq!(tokens[1].kind, TokenKind::Invalid);
        assert_eq!(
            tokens[1].span,
            Span {
                file: 3,
                start: 17,
                end: 19
            }
        );
        assert_eq!(tokens[2].span.start, 19);
    }

    #[test]
    fn parser_preserves_precedence_and_coalesce_associativity() {
        let (module, diagnostics) = parse(0, "fn f() { *a[0] += x ?? y ?? 1 + 2 * 3; }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!()
        };
        let StmtKind::Expr(expr) = &function.body.stmts[0].kind else {
            panic!()
        };
        let ExprKind::Assign(AssignOp::Add, place, value) = &expr.kind else {
            panic!()
        };
        assert!(
            matches!(&place.kind, ExprKind::Unary(UnOp::Deref, inner) if matches!(&inner.kind, ExprKind::Index(..)))
        );
        let ExprKind::Binary(BinOp::Coalesce, _, rest) = &value.kind else {
            panic!()
        };
        let ExprKind::Binary(BinOp::Coalesce, _, rest) = &rest.kind else {
            panic!()
        };
        let ExprKind::Binary(BinOp::Add, _, product) = &rest.kind else {
            panic!()
        };
        assert!(matches!(&product.kind, ExprKind::Binary(BinOp::Mul, _, _)));
    }

    #[test]
    fn parser_recovers_to_following_statements_and_items() {
        let (module, diagnostics) = parse(0, "fn a() { let = 1; let b = ; let c = 5; } fn b() {}");
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert_eq!(module.items.len(), 2);
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!()
        };
        assert_eq!(function.body.stmts.len(), 1);
    }

    #[test]
    fn parser_limits_pathological_expression_chains() {
        let source = format!("fn a() {{ 0{}; }} fn b() {{}}", " + 1".repeat(10_000));
        let (module, diagnostics) = parse(0, &source);
        assert_eq!(module.items.len(), 2);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(diagnostics[0].message.contains("Expression chain"));
    }

    #[test]
    fn parser_preserves_block_spans_and_positions() {
        let source = "fn f() -> i32 { { 1; } { 2 } }";
        let (module, diagnostics) = parse(7, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!()
        };
        let StmtKind::Expr(statement) = &function.body.stmts[0].kind else {
            panic!()
        };
        assert!(matches!(&statement.kind, ExprKind::Block(_)));
        assert_eq!(&source[statement.span.start..statement.span.end], "{ 1; }");
        let tail = function.body.tail.as_ref().unwrap();
        assert!(matches!(&tail.kind, ExprKind::Block(_)));
        assert_eq!(tail.span.file, 7);
        assert_eq!(&source[tail.span.start..tail.span.end], "{ 2 }");
    }

    #[test]
    fn parser_rejects_unsafe_forms_and_accepts_the_word_as_an_identifier() {
        for source in [
            "unsafe fn f() {}",
            "pub unsafe fn f() {}",
            "ffi unsafe fn f();",
            "fn f() -> i32 { unsafe { 2 } }",
        ] {
            let (_, diagnostics) = parse(0, source);
            assert!(!diagnostics.is_empty(), "parsed {source}");
        }

        let source = "fn unsafe() -> i32 { let unsafe = 2; unsafe }";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(matches!(&module.items[0].kind, ItemKind::Function(f) if f.name == "unsafe"));
    }

    #[test]
    fn parser_handles_exported_functions_and_assertions() {
        let source = "#[requires(i < 2)] pub fn f(i: usize) { #[assert(i < 2)] #[assert(i != 3)] } fn g() {}";
        let (module, diagnostics) = parse(2, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(module.items[0].visibility.is_exported());
        let ItemKind::Function(primitive) = &module.items[0].kind else {
            panic!()
        };
        assert_eq!(module.items[0].visibility, Visibility::Export);
        assert_eq!(primitive.requires.len(), 1);
        let first = &primitive.body.stmts[0];
        assert!(matches!(first.kind, StmtKind::Assert(_)));
        assert_eq!(
            &source[first.span.start..first.span.end],
            "#[assert(i < 2)]"
        );
        assert!(matches!(primitive.body.stmts[1].kind, StmtKind::Assert(_)));
        assert!(matches!(&module.items[1].kind, ItemKind::Function(f) if f.name == "g"));
    }

    #[test]
    fn parser_handles_scoped_trust_with_reason() {
        let source = r#"fn f(n: usize) {
            #[trust(n < 4, reason = "reviewed reason")];
            n;
        }"#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!("expected function")
        };
        let StmtKind::Trust(condition, reason) = &function.body.stmts[0].kind else {
            panic!("expected scoped trust statement")
        };
        assert!(matches!(&condition.kind, ExprKind::Binary(BinOp::Lt, ..)));
        assert_eq!(reason, "reviewed reason");
    }

    #[test]
    fn parser_handles_scoped_unchecked_read() {
        let source = r#"fn read(data: &[u8], i: usize) {
            #[unchecked(bounds, reason = "validated by caller")] let value = data[i];
            value;
        }"#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!("expected function")
        };
        let StmtKind::UncheckedRead {
            name,
            value,
            reason,
        } = &function.body.stmts[0].kind
        else {
            panic!("expected unchecked read statement")
        };
        assert_eq!(name, "value");
        assert!(matches!(&value.kind, ExprKind::Index(..)));
        assert_eq!(reason, "validated by caller");
    }

    #[test]
    fn parser_rejects_invalid_scoped_unchecked_read() {
        for source in [
            r#"fn f(data: &[u8], i: usize) { #[unchecked(bounds, reason = "")] let value = data[i]; }"#,
            r#"fn f(data: &[u8], i: usize) { #[unchecked(alignment, reason = "reviewed")] let value = data[i]; }"#,
            r#"fn f(data: &[u8], i: usize) { #[unchecked(bounds, note = "reviewed")] let value = data[i]; }"#,
            r#"fn f(data: &[u8], i: usize) { #[unchecked(bounds, reason = "reviewed")] let value = data[i] }"#,
            r#"fn f(data: &[u8], i: usize) { #[unchecked(bounds, reason = "reviewed")]; let value = data[i]; }"#,
            r#"fn f(data: &[u8], i: usize) { #[unchecked(bounds, reason = "reviewed")] let mut value = data[i]; }"#,
            r#"fn f(data: &[u8], i: usize) { #[unchecked(bounds, reason = "reviewed")] let value: u8 = data[i]; }"#,
        ] {
            let (_, diagnostics) = parse(0, source);
            assert!(
                !diagnostics.is_empty(),
                "accepted invalid unchecked read: {source}"
            );
        }
    }

    #[test]
    fn parser_rejects_invalid_scoped_trust_reason_or_terminator() {
        for source in [
            r#"fn f(n: usize) { #[trust(n < 4, reason = "")]; }"#,
            r#"fn f(n: usize) { #[trust(n < 4, reason = "   ")]; }"#,
            r#"fn f(n: usize) { #[trust(n < 4, reason = "reviewed reason")] }"#,
            r#"fn f(n: usize) { #[trust(n < 4)]; }"#,
            r#"fn f(n: usize) { #[trust(n < 4, note = "reviewed reason")]; }"#,
            r#"fn f(n: usize) { #[trust(n < 4, reason = 1)]; }"#,
        ] {
            let (_, diagnostics) = parse(0, source);
            assert!(!diagnostics.is_empty(), "accepted invalid trust: {source}");
        }
    }

    #[test]
    fn parser_recovers_assertions_and_preserves_next_function() {
        let source = "fn broken() { assert ; assert true; fn recovered() {}";
        let (module, diagnostics) = parse(0, source);
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert_eq!(module.items.len(), 1);
        assert!(matches!(&module.items[0].kind, ItemKind::Function(f) if f.name == "recovered"));
    }

    #[test]
    fn parser_handles_imports_contracts_and_nested_options() {
        let source = "#[requires(i < items.len())] #[ensures(true)] pub fn f(items: &[i32], i: usize) -> Option<i32> { let x: Option<Option<i32>>=None; items[i] } use utilities::f as get;";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!()
        };
        assert!(module.items[0].visibility.is_exported());
        assert_eq!(function.requires.len(), 1);
        assert_eq!(function.ensures.len(), 1);
        assert!(
            matches!(&module.items[1].kind, ItemKind::Use { alias: Some(alias), .. } if alias == "get")
        );
    }

    #[test]
    fn parser_distinguishes_owned_types_from_growable_arrays() {
        let (module, diagnostics) = parse(0, "fn f(a: @i32, b: @[i32], c: @[i32; 2]) {}");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!()
        };
        assert!(
            matches!(&function.params[0].ty.kind, TypeKind::Owner(inner) if matches!(inner.kind, TypeKind::Named(_)))
        );
        assert!(matches!(
            &function.params[1].ty.kind,
            TypeKind::HeapArray(_)
        ));
        assert!(
            matches!(&function.params[2].ty.kind, TypeKind::Owner(inner) if matches!(inner.kind, TypeKind::InlineArray(_, 2)))
        );
    }

    #[test]
    fn parser_distinguishes_directives_from_comptime_expressions() {
        let source = r#"
            #[allocator(MyAllocator)]
            #[requires(n > 0)]
            #[ensures(result > 0)]
            fn run(n: i32) -> i32 {
                #[assert(n > 0)]
                #[invariant(n > 0)]
                #[invariant(n < 100)]
                while false {}
                let x = #double(4) + 1;
                let y = #{ let x = #3; x };
                let z = [#4, 2];
                z[#0]
            }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Directive(directive) = &module.items[0].kind else {
            panic!()
        };
        assert_eq!(directive.name, "allocator");
        let ItemKind::Function(function) = &module.items[1].kind else {
            panic!()
        };
        assert_eq!(function.requires.len(), 1);
        assert_eq!(function.ensures.len(), 1);
        assert!(matches!(function.body.stmts[0].kind, StmtKind::Assert(_)));
        assert!(
            matches!(&function.body.stmts[1].kind, StmtKind::While { invariants, .. } if invariants.len() == 2)
        );
        let StmtKind::Let { init: Some(x), .. } = &function.body.stmts[2].kind else {
            panic!()
        };
        assert!(
            matches!(&x.kind, ExprKind::Binary(BinOp::Add, left, _) if matches!(&left.kind, ExprKind::StageInvoke { path, args, form:StageInvocationForm::Function(AllocationEffect::Free), .. } if path == &["double"] && args.len() == 1))
        );
        let StmtKind::Let { init: Some(y), .. } = &function.body.stmts[3].kind else {
            panic!()
        };
        assert!(matches!(y.kind, ExprKind::ComptimeBlock(_)));
        let StmtKind::Let { init: Some(z), .. } = &function.body.stmts[4].kind else {
            panic!()
        };
        assert!(
            matches!(&z.kind, ExprKind::Array(values) if matches!(values[0].kind, ExprKind::Comptime(_)))
        );
        assert!(
            matches!(&function.body.tail.as_ref().unwrap().kind, ExprKind::Index(_, index) if matches!(index.kind, ExprKind::Comptime(_)))
        );
    }

    #[test]
    fn parser_checks_directive_placement_and_preserves_following_items() {
        let source = r#"
            #[assert(true)]
            #[requires(true)]
            struct M { n: i32 }
            fn f() {
                #[allocator(A)]
                #[target(hosted)]
                #[invariant(true)]
                let value = 1;
                #[unknown(value)]
                #[assert(value == 1)]
            }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert_eq!(diagnostics.len(), 5, "{diagnostics:?}");
        assert!(diagnostics[0].message.contains("function body"));
        assert!(diagnostics[1].message.contains("function declaration"));
        assert!(diagnostics[2].message.contains("project root"));
        assert!(diagnostics[3].message.contains("immediately precede"));
        assert!(diagnostics[4].message.contains("Unknown local"));
        assert_eq!(module.items.len(), 2);
        let ItemKind::Function(function) = &module.items[1].kind else {
            panic!()
        };
        assert!(matches!(
            function.body.stmts[0].kind,
            StmtKind::Allocator(_)
        ));
        assert!(matches!(function.body.stmts[1].kind, StmtKind::Let { .. }));
        assert!(matches!(function.body.stmts[2].kind, StmtKind::Assert(_)));
    }

    #[test]
    fn parser_handles_named_contracts_and_clause_lists() {
        let source = r#"
            pub contract Fits<T>(items: &[T], i: usize) { i < items.len() }
            contract Active(flag: bool) { flag }

            #[requires(true)]
            fn use_item(items: &[i32], n: usize) -> i32
                req: [predicates::Fits(items, 0), n > 0,]
                ens: [result == old(items[0])]
            {
                for i in 0..n
                    inv: [i <= n, predicates::Fits(items, 0)]
                {}
                while false inv: [true] {}
                loop inv: [true] { break; }
                for item in items inv: [true] {}
                return items[0];
            }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(module.items.len(), 3);
        let ItemKind::Function(contract) = &module.items[0].kind else {
            panic!("expected contract")
        };
        assert!(module.items[0].visibility.is_exported());
        assert_eq!(contract.kind, FunctionKind::Predicate);
        assert_eq!(contract.name, "Fits");
        assert_eq!(contract.generics, ["T"]);
        assert_eq!(contract.params.len(), 2);
        assert!(matches!(
            contract.body.tail.as_ref().unwrap().kind,
            ExprKind::Binary(BinOp::Lt, _, _)
        ));

        let ItemKind::Function(function) = &module.items[2].kind else {
            panic!("expected function")
        };
        assert_eq!(function.requires.len(), 3);
        assert_eq!(function.ensures.len(), 1);
        let locations: Vec<_> = function.requires[1..]
            .iter()
            .map(|clause| &source[clause.span.start..clause.span.end])
            .collect();
        assert_eq!(locations, ["predicates::Fits(items, 0)", "n > 0"]);
        let StmtKind::ForRange {
            name,
            start,
            end,
            invariants,
            ..
        } = &function.body.stmts[0].kind
        else {
            panic!("expected range loop")
        };
        assert_eq!(name, "i");
        assert_eq!(start.kind, ExprKind::Int(0));
        assert_eq!(end.kind, ExprKind::Path(vec!["n".into()]));
        assert_eq!(invariants.len(), 2);
        assert!(
            matches!(&function.body.stmts[1].kind, StmtKind::While { invariants, .. } if invariants.len() == 1)
        );
        assert!(
            matches!(&function.body.stmts[2].kind, StmtKind::Loop { invariants, .. } if invariants.len() == 1)
        );
        assert!(
            matches!(&function.body.stmts[3].kind, StmtKind::For { invariants, .. } if invariants.len() == 1)
        );
    }

    #[test]
    fn proof_clause_names_stay_contextual() {
        let source = r#"
            fn contract(req: bool, ens: bool) -> bool req: [] ens: [] { req && ens }
            fn spec(implies: bool) -> bool { implies }
            fn run(inv: bool) -> bool { spec(contract(inv, inv)) }
            fn check(contract: bool, allowed: bool) -> bool { contract implies (allowed) }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(module.items.len(), 4);
    }

    #[test]
    fn parser_shares_function_syntax_for_predicates_lemmas_and_specifications() {
        let source = r#"
            pub contract Positive(n: i32) { n > 0 }
            spec fn max_count() -> i32 = 99;
            contract VerifyLimit(n: i32)
                req: [Positive(n), n <= max_count()]
                ens: [n <= 99]
            {
                #[assert(n <= 99)];
                #[assert({ let limit = max_count(); n <= limit })]
            }
            trait Stackable {
                spec fn count(&self) -> u32;
                contract Valid(&self) { self.count() <= 99 }
                fn remaining(&self) -> u32 req: [self.Valid()];
            }
            impl Stackable for Item {
                spec fn count(&self) -> u32 = (*self).count;
                fn remaining(&self) -> u32 { 99 - (*self).count }
            }
        "#;
        let (tokens, errors) = lex(0, source);
        assert!(errors.is_empty(), "{errors:?}");
        let (module, diagnostics, has_staging) = parse_tokens_with_staging(&tokens, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(!has_staging);
        let function = |index: usize| {
            let ItemKind::Function(function) = &module.items[index].kind else {
                panic!()
            };
            function
        };
        assert_eq!(function(0).kind, FunctionKind::Predicate);
        assert!(
            matches!(&function(0).ret.as_ref().unwrap().kind, TypeKind::Named(path) if path == &["bool"])
        );
        assert_eq!(function(1).kind, FunctionKind::Spec);
        let lemma = function(2);
        assert_eq!(lemma.kind, FunctionKind::Lemma);
        assert!(lemma.ret.is_none());
        assert_eq!(lemma.requires.len(), 2);
        assert_eq!(lemma.ensures.len(), 1);
        assert!(matches!(
            &lemma.body.stmts[0].kind,
            StmtKind::Assert(Expr {
                kind: ExprKind::Binary(..),
                ..
            })
        ));
        assert!(matches!(
            &lemma.body.stmts[1].kind,
            StmtKind::Assert(Expr {
                kind: ExprKind::Block(..),
                ..
            })
        ));
        let ItemKind::Trait(stack) = &module.items[3].kind else {
            panic!()
        };
        assert_eq!(stack.methods[0].function.kind, FunctionKind::Spec);
        assert!(!stack.methods[0].has_body);
        assert_eq!(stack.methods[1].function.kind, FunctionKind::Predicate);
        assert!(stack.methods[1].has_body);
        assert_eq!(stack.methods[2].function.kind, FunctionKind::Runtime);
        let ItemKind::Impl(implementation) = &module.items[4].kind else {
            panic!()
        };
        assert_eq!(implementation.methods[0].function.kind, FunctionKind::Spec);
        assert!(implementation.methods[0].has_body);
    }

    #[test]
    fn implication_is_lazy_contextual_and_right_associative() {
        let (module, diagnostics) = parse(
            0,
            "contract Holds(a: bool, b: bool, c: bool, d: bool) { a || b implies c implies d }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(predicate) = &module.items[0].kind else {
            panic!()
        };
        let ExprKind::Binary(BinOp::Or, left, right) = &predicate.body.tail.as_ref().unwrap().kind
        else {
            panic!()
        };
        assert!(
            matches!(&left.kind, ExprKind::Unary(UnOp::Not, precondition) if matches!(precondition.kind, ExprKind::Binary(BinOp::Or, ..)))
        );
        assert!(
            matches!(&right.kind, ExprKind::Binary(BinOp::Or, precondition, _) if matches!(precondition.kind, ExprKind::Unary(UnOp::Not, ..)))
        );
    }

    #[test]
    fn only_traits_can_declare_abstract_predicates() {
        let source = r#"
            trait Check { contract Valid(&self) {} }
            impl Check for Data { contract Valid(&self) { (*self).count > 0 } }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Trait(interface) = &module.items[0].kind else {
            panic!("expected trait")
        };
        let abstract_predicate = &interface.methods[0];
        assert_eq!(abstract_predicate.function.kind, FunctionKind::Predicate);
        assert!(!abstract_predicate.has_body);
        assert!(matches!(
            &abstract_predicate.function.ret.as_ref().unwrap().kind,
            TypeKind::Named(path) if path == &["bool"]
        ));
        let ItemKind::Impl(implementation) = &module.items[1].kind else {
            panic!("expected impl")
        };
        assert_eq!(
            implementation.methods[0].function.kind,
            FunctionKind::Predicate
        );
        assert!(implementation.methods[0].has_body);
    }

    #[test]
    fn every_contract_declaration_requires_a_braced_body() {
        for invalid in [
            "contract Valid();",
            "contract Valid() = true;",
            "contract Valid() = { true }",
            "contract Show() ens: [true];",
            "trait Check { contract Valid(&self); }",
            "trait Check { contract Valid(&self) = true; }",
            "impl Check for Data { contract Valid(&self); }",
            "impl Check for Data { contract Valid(&self) = true; }",
        ] {
            let (_, diagnostics) = parse(0, invalid);
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.message.contains("`{` to open a block")),
                "{invalid}: {diagnostics:?}"
            );
        }
    }

    #[test]
    fn a_contract_block_keeps_ghost_bindings_and_a_quantified_tail() {
        let source = r"
            contract PositivePrefix(items: &[i32; 3]) {
                let count = items.len();
                for i in 0..count { items[i] > 0 }
            }
        ";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!("expected a contract")
        };
        assert_eq!(function.kind, FunctionKind::Predicate);
        assert!(matches!(&function.body.stmts[0].kind, StmtKind::Let { .. }));
        assert!(matches!(
            &function.body.tail.as_ref().unwrap().kind,
            ExprKind::Quantified { binder, .. } if binder == "i"
        ));
    }

    #[test]
    fn pure_declarations_reject_observable_contract_clauses_and_recover() {
        let source = "spec fn count() -> u32 effects: [] = 1;\nfn recovered() { #[assert(true)]; }";
        let (module, diagnostics) = parse(0, source);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(diagnostics[0].message.contains("trusted FFI import"));
        let [item] = module.items.as_slice() else {
            panic!("{:?}", module.items)
        };
        assert!(matches!(&item.kind, ItemKind::Function(function) if function.name == "recovered"));
    }

    #[test]
    fn associated_output_syntax_keeps_reference_and_projection_distinct() {
        let (module, errors)=parse(0, r#"
            trait Iterator[Item] { fn next(&self)->Item; }
            struct Counter {value:u32}
            impl Iterator[Item=u32] for Counter {fn next(&self)->u32{self.value}}
            fn next<I:Iterator[Item=u32]>(value:&I)->I[Item]{value.next()}
        "#);
        assert!(errors.is_empty(), "{errors:#?}");
        let ItemKind::Trait(decl)=&module.items[0].kind else{panic!("trait")};
        assert!(decl.input_generics().is_empty());
        assert_eq!(decl.associated_names().map(String::as_str).collect::<Vec<_>>(),["Item"]);
        let ItemKind::Impl(implementation)=&module.items[2].kind else{panic!("impl")};
        assert!(matches!(&implementation.trait_ty.kind,TypeKind::AssociatedRef {path,inputs,outputs,..}
            if path==&["Iterator"] && inputs.is_empty() && outputs.len()==1 &&
            outputs[0].name.as_deref()==Some("Item") &&
            matches!(&outputs[0].value.kind,TypeKind::Named(path) if path==&["u32"])));
        let ItemKind::Function(function)=&module.items[3].kind else{panic!("function")};
        assert!(matches!(&function.trait_bound.as_ref().unwrap().kind,TypeKind::AssociatedRef {..}));
        assert!(matches!(&function.ret.as_ref().unwrap().kind,TypeKind::Projection(base,member)
            if member=="Item" && matches!(&base.kind,TypeKind::Named(path) if path==&["I"])));
    }

    #[test]
    fn parser_handles_trait_contracts_and_storage_types() {
        let source = r#"
            pub trait Collection<T> {
                fn len(&self) -> usize;

                #[requires(i < self.len())]
                fn get(&self, i: usize) -> &T;
            }

            impl Collection<i32> for [i32; 3] {
                fn len(&self) -> usize { 3 }
                #[requires(i < self.len())]
                fn get(&self, i: usize) -> &i32 { &self[i] }
            }

            fn demo<T>(item: T) {
                let letter: char = '\u{1f389}';
                let text: &str = "caf\u{e9}";
                let mut owned_text: @str = @"Hello";
                let path: &Path = Path::view("assets/player.png");
                let mut owned_path: @Path = @Path::view("assets");
                let mut scores: @Map<str, i32> = @Map::new();
            }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Trait(collection) = &module.items[0].kind else {
            panic!()
        };
        assert_eq!(collection.generics, ["T"]);
        assert!(!collection.methods[1].has_body);
        assert_eq!(collection.methods[1].function.requires.len(), 1);
        let receiver = &collection.methods[1].function.params[0];
        assert_eq!(receiver.name, "self");
        assert!(
            matches!(&receiver.ty.kind, TypeKind::Pointer { mutable: false, inner } if matches!(&inner.kind, TypeKind::Named(path) if path == &["Self"]))
        );
        let ItemKind::Impl(implementation) = &module.items[1].kind else {
            panic!()
        };
        assert!(implementation.methods[1].has_body);
        assert!(matches!(
            implementation.trait_ty.kind,
            TypeKind::Generic(..)
        ));
        let ItemKind::Function(function) = &module.items[2].kind else {
            panic!()
        };
        assert_eq!(function.generics, ["T"]);
        assert!(
            matches!(&function.body.stmts[0].kind, StmtKind::Let { init: Some(expr), .. } if expr.kind == ExprKind::Char(char::from_u32(0x1f389).unwrap()))
        );
        assert!(
            matches!(&function.body.stmts[1].kind, StmtKind::Let { init: Some(expr), .. } if expr.kind == ExprKind::Text("caf\u{e9}".into()))
        );
        assert!(
            matches!(&function.body.stmts[5].kind, StmtKind::Let { ty: Some(ty), .. } if matches!(&ty.kind, TypeKind::Owner(inner) if matches!(inner.kind, TypeKind::Generic(..))))
        );
    }

    #[test]
    fn parser_handles_inherent_impls_on_all_variant_forms() {
        let source = r#"
            enum Event<T> {
                Quit,
                Data(T),
                Move { x: f32, y: f32 },
            }

            impl<T> Event<T>::Quit {
                pub fn is_terminal(&self) -> bool { true }
            }

            impl<T> Event<T>::Data {
                pub fn inner(self) -> T { self.0 }
                fn set(&mut self, value: T) { self.0 = value; }
            }

            impl<T> Event<T>::Move {
                pub fn x(&self) -> f32 { self.x }
            }

            impl Event<i32> {
                fn valid(&self) -> bool { true }
            }

            struct Record { value: usize }
            impl Record {
                fn value(&self) -> usize
                    ens: [result <= 3]
                { 3 }
            }

            fn moves(items: &[Event<i32>::Move]) -> Event<i32>::Move {
                Event::Move { x: 1.0, y: 2.0 }
            }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        for (item, variant) in module.items[1..4].iter().zip(["Quit", "Data", "Move"]) {
            let ItemKind::InherentImpl(declaration) = &item.kind else {
                panic!("{item:?}")
            };
            assert_eq!(declaration.generics, ["T"]);
            assert!(matches!(&declaration.target.kind,
                TypeKind::Generic(path, arguments)
                if path == &["Event", variant] && arguments.len() == 1));
            assert_eq!(declaration.methods[0].visibility, Some(Visibility::Export));
            assert_eq!(declaration.methods[0].function.params[0].name, "self");
            if variant == "Data" {
                let method = &declaration.methods[0].function;
                assert!(
                    matches!(&method.params[0].ty.kind, TypeKind::Named(path) if path == &["Self"])
                );
                assert!(
                    matches!(&method.body.tail.as_ref().unwrap().kind, ExprKind::Field(_, name, _) if name == "0")
                );
                let mutable = &declaration.methods[1].function.params[0];
                assert!(
                    matches!(&mutable.ty.kind, TypeKind::Pointer { mutable: true, inner }
                    if matches!(&inner.kind, TypeKind::Named(path) if path == &["Self"]))
                );
            } else {
                assert!(matches!(&declaration.methods[0].function.params[0].ty.kind,
                    TypeKind::Pointer { mutable: false, inner }
                    if matches!(&inner.kind, TypeKind::Named(path) if path == &["Self"])));
            }
        }
        assert!(
            matches!(&module.items[4].kind, ItemKind::InherentImpl(declaration)
            if declaration.generics.is_empty()
                && matches!(&declaration.target.kind, TypeKind::Generic(path, _) if path == &["Event"]))
        );
        assert!(
            matches!(&module.items[6].kind, ItemKind::InherentImpl(declaration)
            if matches!(&declaration.target.kind, TypeKind::Named(path) if path == &["Record"])
                && declaration.methods[0].function.ensures.len() == 1)
        );
        let ItemKind::Function(function) = &module.items[7].kind else {
            panic!()
        };
        assert!(matches!(&function.ret.as_ref().unwrap().kind,
            TypeKind::Generic(path, _) if path == &["Event", "Move"]));
        assert!(matches!(&function.body.tail.as_ref().unwrap().kind,
            ExprKind::Record(path, _) if path == &["Event", "Move"]));
    }

    #[test]
    fn parser_distinguishes_builtin_option_variant_types_and_values() {
        let source = r#"
            fn present() -> Option<i32>::Some { Option::Some(3) }
            fn absent() -> Option<i32>::None { Option::None }
            fn legacy() -> Option<i32> { None }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let [present, absent, legacy] = module.items.as_slice() else {
            panic!()
        };
        let ItemKind::Function(present) = &present.kind else {
            panic!()
        };
        let ItemKind::Function(absent) = &absent.kind else {
            panic!()
        };
        let ItemKind::Function(legacy) = &legacy.kind else {
            panic!()
        };
        for (function, variant) in [(present, "Some"), (absent, "None")] {
            assert!(matches!(&function.ret.as_ref().unwrap().kind,
                TypeKind::Generic(path, args)
                if path == &["Option", variant] && args.len() == 1));
        }
        assert!(matches!(&present.body.tail.as_ref().unwrap().kind,
            ExprKind::Call(callee, arguments, _) if arguments.len() == 1
                && matches!(&callee.kind, ExprKind::Path(path) if path == &["Option", "Some"])));
        assert!(matches!(&absent.body.tail.as_ref().unwrap().kind,
            ExprKind::Path(path) if path == &["Option", "None"]));
        assert!(matches!(
            &legacy.ret.as_ref().unwrap().kind,
            TypeKind::Option(_)
        ));
        assert!(matches!(
            &legacy.body.tail.as_ref().unwrap().kind,
            ExprKind::None
        ));
    }

    #[test]
    fn parser_handles_exported_implementations_and_local_selections() {
        let source = r#"
            pub impl protocol::ReadAs<i32> for model::Foo {
                fn read(self: &model::Foo) -> i32 { 1 }
            }
            use adapter_a as A;
            use impl A::ReadAs<i32> for model::Foo;
            impl protocol::ReadAs<bool> for model::Foo {
                fn read(&self) -> bool { false }
            }
        "#;
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let [exported, import, selection, plain_impl] = module.items.as_slice() else {
            panic!("Expected four items: {:?}", module.items);
        };
        assert!(exported.visibility.is_exported() && matches!(&exported.kind, ItemKind::Impl(_)));
        assert!(matches!(&import.kind, ItemKind::Use { alias: Some(alias), .. } if alias == "A"));
        assert!(!selection.visibility.is_exported());
        let ItemKind::UseImpl { trait_ty, target } = &selection.kind else {
            panic!("Expected an implementation selection: {selection:?}");
        };
        let TypeKind::Generic(path, arguments) = &trait_ty.kind else {
            panic!("Expected a generic implementation path: {trait_ty:?}");
        };
        assert_eq!(path, &["A", "ReadAs"]);
        assert!(
            matches!(arguments.as_slice(), [Type { kind: TypeKind::Named(path), .. }] if path == &["i32"])
        );
        assert!(matches!(&target.kind, TypeKind::Named(path) if path == &["model", "Foo"]));
        assert!(
            !plain_impl.visibility.is_exported() && matches!(&plain_impl.kind, ItemKind::Impl(_))
        );

        let (_, diagnostics) = parse(0, "pub use impl A::ReadAs<i32> for model::Foo;");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic
                .message
                .contains("Remove the visibility modifier from `use impl`")
        }));
    }

    #[test]
    fn lexer_checks_unicode_scalar_literals_and_escape_errors() {
        let (tokens, diagnostics) = lex(0, r#"'\u{D800}' 'ab' "\Q" '\\' 'A'"#);
        assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
        assert!(diagnostics[0].message.contains("Unicode scalar"));
        assert!(diagnostics[1].message.contains("exactly one"));
        assert!(diagnostics[2].message.contains("Unknown escape"));
        assert_eq!(tokens[3].kind, TokenKind::Char);
        assert_eq!(tokens[4].kind, TokenKind::Char);
    }
}
#[test]
fn staging_flag_tracks_expressions_and_not_directive_markers() {
    for (source, expected) in [
        ("fn check() { #[assert(1 == 1)] }", false),
        ("fn check() { #[assert(#answer[] == 1)] }", true),
        ("fn check() { let values = [#value[], 2]; }", true),
        ("fn check() { let values = [#value(), 2]; }", true),
        ("fn check() { let value = #{ 1 }; }", true),
        ("fn check() { let value = quote { x }; }", true),
    ] {
        let (tokens, lex_errors) = lex(0, source);
        let (_, parse_errors, has_staging) = parse_tokens_with_staging(&tokens, source);
        assert!(lex_errors.is_empty(), "{lex_errors:?}");
        assert!(parse_errors.is_empty(), "{parse_errors:?}");
        assert_eq!(has_staging, expected, "{source}");
    }
}
