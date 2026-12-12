use crate::diag::{Diagnostic, Span};

const MAX_NESTING: usize = 128;
const MAX_EXPRESSION_CHAIN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenKind {
    Ident,
    Integer,
    Char,
    Text,
    Let,
    Mut,
    Fn,
    Macro,
    Struct,
    Quote,
    Return,
    If,
    Else,
    While,
    Loop,
    For,
    In,
    Break,
    Continue,
    Mod,
    Use,
    As,
    Trait,
    Impl,
    Pub,
    Requires,
    Ensures,
    Invariant,
    Unsafe,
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

pub fn lex(file: usize, text: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    use TokenKind::*;
    let bytes = text.as_bytes();
    let mut tokens = Vec::with_capacity((bytes.len() / 4 + 1).min(4096));
    let mut errors = Vec::new();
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
                match &text[start..i] {
                    "let" => Let,
                    "mut" => Mut,
                    "fn" => Fn,
                    "macro" => Macro,
                    "struct" => Struct,
                    "quote" => Quote,
                    "return" => Return,
                    "if" => If,
                    "else" => Else,
                    "while" => While,
                    "loop" => Loop,
                    "for" => For,
                    "in" => In,
                    "break" => Break,
                    "continue" => Continue,
                    "mod" => Mod,
                    "use" => Use,
                    "as" => As,
                    "trait" => Trait,
                    "impl" => Impl,
                    "pub" => Pub,
                    "requires" => Requires,
                    "ensures" => Ensures,
                    "invariant" => Invariant,
                    "unsafe" => Unsafe,
                    "assert" => Assert,
                    "true" => True,
                    "false" => False,
                    "None" => None,
                    _ => Ident,
                }
            }
            b if b.is_ascii_digit() => {
                while bytes
                    .get(i)
                    .is_some_and(|b| b.is_ascii_digit() || *b == b'_')
                {
                    i += 1;
                }
                Integer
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
        tokens.push(Token {
            kind,
            span: Span {
                file,
                start,
                end: i,
            },
        });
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub public: bool,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    Function(Function),
    Macro(MacroDecl),
    MacroFunction(ProceduralMacro),
    Struct(StructDecl),
    Attributed {
        attributes: Vec<Attribute>,
        item: Box<Item>,
    },
    Directive(Directive),
    Trait(TraitDecl),
    Impl(ImplDecl),
    Module {
        name: String,
        body: Option<Module>,
    },
    Use {
        path: Vec<String>,
        alias: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delimiter {
    Parenthesis,
    Bracket,
    Brace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroDecl {
    pub name: String,
    pub arms: Vec<MacroArm>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroArm {
    pub pattern: Vec<TokenTree>,
    pub template: Vec<TokenTree>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProceduralMacro {
    pub name: String,
    pub params: Vec<SyntaxParam>,
    pub ret: Type,
    pub body: Block,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxParam {
    pub name: String,
    pub variadic: bool,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub path: Vec<String>,
    pub arguments: Option<Vec<TokenTree>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDecl {
    pub name: String,
    pub generics: Vec<String>,
    pub fields: Vec<StructField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructField {
    pub public: bool,
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directive {
    pub name: String,
    pub argument: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitDecl {
    pub name: String,
    pub generics: Vec<String>,
    pub methods: Vec<Method>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplDecl {
    pub trait_ty: Type,
    pub target: Type,
    pub methods: Vec<Method>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Method {
    pub function: Function,
    pub has_body: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    pub unsafe_fn: bool,
    pub generics: Vec<String>,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub body: Block,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub mutable: bool,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeKind {
    Named(Vec<String>),
    Generic(Vec<String>, Vec<Type>),
    Unit,
    InlineArray(Box<Type>, usize),
    HeapArray(Box<Type>),
    Owner(Box<Type>),
    Slice(Box<Type>),
    Option(Box<Type>),
    Pointer { mutable: bool, inner: Box<Type> },
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StmtKind {
    Let {
        name: String,
        mutable: bool,
        ty: Option<Type>,
        init: Option<Expr>,
    },
    Expr(Expr),
    Assert(Expr),
    Return(Option<Expr>),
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
        name: String,
        iterable: Expr,
        invariants: Vec<Expr>,
        body: Block,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quotation {
    pub tokens: Vec<TokenTree>,
    pub interpolations: Vec<QuoteInterpolation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteInterpolation {
    pub span: Span,
    pub expression: Expr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprKind {
    Int(u128),
    Char(char),
    Text(String),
    Comptime(Box<Expr>),
    ComptimeBlock(Block),
    StageInvoke {
        path: Vec<String>,
        args: Vec<TokenTree>,
    },
    Quote(Quotation),
    Bool(bool),
    None,
    Path(Vec<String>),
    Unit,
    Array(Vec<Expr>),
    HeapArray(Vec<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Assign(AssignOp, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Method(Box<Expr>, String, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Quantified {
        binder: String,
        start: Box<Expr>,
        end: Box<Expr>,
        predicate: Box<Expr>,
    },
    Block(Block),
    Unsafe(Block),
    If {
        condition: Box<Expr>,
        then_block: Block,
        else_expr: Option<Box<Expr>>,
    },
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    Alloc,
    Destroy,
    Addr,
    AddrMut,
    Deref,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    let Some(mut parser) = parser(tokens, text) else {
        return (Module { items: Vec::new() }, Vec::new());
    };
    let module = parser.module(false);
    (module, parser.errors)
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
    })
}

pub fn parse_expression(file: usize, text: &str) -> (Option<Expr>, Vec<Diagnostic>) {
    fragment(file, text, |p| p.expr(0))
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
    fragment_range(file, text, start, end, |p| p.expr(0))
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
    let Some(source) = text.get(start..end) else {
        return (
            None,
            vec![Diagnostic::error(
                "HUE-P001",
                "Invalid source range for syntax fragment",
                Span::new(file, start.min(text.len()), start.min(text.len())),
            )],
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
    (value, errors)
}

type Parse<T> = Result<T, ()>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FunctionKind {
    Free,
    Trait,
    Impl,
}

struct Parser<'a> {
    tokens: &'a [Token],
    text: &'a str,
    at: usize,
    previous: Span,
    virtual_token: Option<Token>,
    errors: Vec<Diagnostic>,
    depth: usize,
}

impl Parser<'_> {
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

    fn name(&mut self) -> Parse<String> {
        let token = self.expect(TokenKind::Ident, "an identifier")?;
        Ok(self.text[token.span.start..token.span.end].to_owned())
    }

    fn path(&mut self) -> Parse<Vec<String>> {
        let mut path = vec![self.name()?];
        while self.eat(TokenKind::PathSep) {
            path.push(self.name()?);
        }
        Ok(path)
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

    fn directive_start(&self) -> bool {
        use TokenKind::*;
        self.at(LBracket)
            && self.next(1) == Some(Hash)
            && (self.next(3) == Some(Colon)
                || matches!(self.next(2), Some(Requires | Ensures | Assert | Invariant)))
    }

    fn directive(&mut self) -> Parse<Directive> {
        use TokenKind::*;
        let start = self.expect(LBracket, "`[` before directive")?.span;
        self.expect(Hash, "`#` before directive name")?;
        let token = self.peek();
        if !matches!(token.kind, Ident | Requires | Ensures | Assert | Invariant) {
            self.error(token.span, "Expected a directive name");
            return Err(());
        }
        self.bump();
        let name = self.text[token.span.start..token.span.end].to_owned();
        self.expect(Colon, "`:` after directive name")?;
        self.expect(LBrace, "`{` before directive argument")?;
        let argument = self.expr(0)?;
        self.expect(RBrace, "`}` after directive argument")?;
        self.expect(RBracket, "`]` after directive")?;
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

    fn item_start(&self) -> bool {
        use TokenKind::*;
        match self.peek().kind {
            Fn | Pub | Mod | Use | Trait | Impl | Macro | Struct => true,
            Unsafe => self
                .tokens
                .get(self.at + 1)
                .is_some_and(|token| token.kind == Fn),
            _ => false,
        }
    }

    fn module(&mut self, inside_braces: bool) -> Module {
        use TokenKind::*;
        let mut items = Vec::new();
        while !(self.at(Eof) || inside_braces && self.at(RBrace)) {
            let before = self.at;
            match self.item() {
                Ok(item) => items.push(item),
                Err(()) => {
                    if self.at == before {
                        self.bump();
                    }
                    while !(self.at(Eof)
                        || self.at(RBrace)
                        || self.item_start()
                        || self.attribute_start())
                    {
                        if self.eat(Semi) {
                            break;
                        }
                        self.bump();
                    }
                }
            }
        }
        Module { items }
    }

    fn item(&mut self) -> Parse<Item> {
        use TokenKind::*;
        let start = self.peek().span;
        let mut contracts = (Vec::new(), Vec::new());
        let mut attributes = Vec::new();
        while self.attribute_start() {
            if self
                .next(2)
                .is_some_and(|kind| matches!(kind, Requires | Ensures | Assert | Invariant))
                || self.next_name_is(2, "target")
                || self.next_name_is(2, "allocator")
            {
                let directive = self.directive()?;
                match directive.name.as_str() {
                    "requires" => contracts.0.push(directive.argument),
                    "ensures" => contracts.1.push(directive.argument),
                    "assert" | "invariant" => {
                        self.error(
                            directive.span,
                            "This verification directive belongs in a function body",
                        );
                        return Err(());
                    }
                    _ if attributes.is_empty()
                        && contracts.0.is_empty()
                        && contracts.1.is_empty() =>
                    {
                        return Ok(Item {
                            public: false,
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
                attributes.push(self.attribute()?);
            }
        }
        let public = self.eat(Pub);
        if !(contracts.0.is_empty() && contracts.1.is_empty())
            && !matches!(self.peek().kind, Fn | Unsafe)
        {
            self.error(
                start,
                "Contract directives must immediately precede a function declaration",
            );
            return Err(());
        }
        let kind = match self.peek().kind {
            Fn | Unsafe => {
                ItemKind::Function(self.function(contracts, FunctionKind::Free)?.function)
            }
            Macro => {
                self.bump();
                if self.eat(Fn) {
                    ItemKind::MacroFunction(self.procedural_macro()?)
                } else {
                    ItemKind::Macro(self.macro_decl()?)
                }
            }
            Struct => ItemKind::Struct(self.struct_decl()?),
            Trait => ItemKind::Trait(self.trait_decl()?),
            Impl if !public => ItemKind::Impl(self.impl_decl()?),
            Mod => {
                self.bump();
                let name = self.name()?;
                let body = if self.eat(LBrace) {
                    let body = self.nested(|p| Ok(p.module(true)))?;
                    self.expect(RBrace, "`}` after module body")?;
                    Some(body)
                } else {
                    self.expect(Semi, "`;` after module declaration")?;
                    Option::None
                };
                ItemKind::Module { name, body }
            }
            Use => {
                self.bump();
                let path = self.import_path()?;
                let alias = if self.eat(As) {
                    Some(self.name()?)
                } else {
                    Option::None
                };
                if alias.is_some() && path.last().is_some_and(|part| part == "*") {
                    self.error(start, "A glob import cannot have an alias");
                    return Err(());
                }
                self.expect(Semi, "`;` after import")?;
                ItemKind::Use { path, alias }
            }
            kind => {
                if kind != Invalid {
                    self.error(
                        self.peek().span,
                        "Expected a function, macro, struct, trait, impl, module, import, or project directive",
                    );
                }
                return Err(());
            }
        };
        let item = Item {
            public,
            kind,
            span: self.finish(start),
        };
        if attributes.is_empty() {
            return Ok(item);
        }
        let span = item.span;
        Ok(Item {
            public,
            span,
            kind: ItemKind::Attributed {
                attributes,
                item: Box::new(item),
            },
        })
    }

    fn import_path(&mut self) -> Parse<Vec<String>> {
        let mut path = vec![self.name()?];
        while self.eat(TokenKind::PathSep) {
            if self.eat(TokenKind::Star) {
                path.push("*".into());
                break;
            }
            path.push(self.name()?);
        }
        Ok(path)
    }

    fn attribute_start(&self) -> bool {
        self.at(TokenKind::LBracket) && self.next(1) == Some(TokenKind::Hash)
    }

    fn next_name_is(&self, offset: usize, name: &str) -> bool {
        self.tokens.get(self.at + offset).is_some_and(|token| {
            token.kind == TokenKind::Ident && &self.text[token.span.start..token.span.end] == name
        })
    }

    fn attribute(&mut self) -> Parse<Attribute> {
        use TokenKind::*;
        let start = self.expect(LBracket, "`[` before attribute")?.span;
        self.expect(Hash, "`#` before attribute name")?;
        let path = self.path()?;
        let arguments = if self.eat(Colon) {
            Some(self.token_group(Delimiter::Brace)?)
        } else {
            Option::None
        };
        self.expect(RBracket, "`]` after attribute")?;
        Ok(Attribute {
            path,
            arguments,
            span: self.finish(start),
        })
    }

    fn macro_decl(&mut self) -> Parse<MacroDecl> {
        use TokenKind::*;
        let name = self.name()?;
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
        let name = self.name()?;
        self.expect(LParen, "`(` after macro function name")?;
        let params = self.list(RParen, "`)` after macro parameters", |p| {
            let start = p.peek().span;
            let name = p.name()?;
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
        let name = self.name()?;
        let generics = self.generic_names()?;
        self.expect(LBrace, "`{` before struct fields")?;
        let fields = self.list(RBrace, "`}` after struct fields", |p| {
            let start = p.peek().span;
            let public = p.eat(Pub);
            let name = p.name()?;
            p.expect(Colon, "`:` after field name")?;
            let ty = p.ty()?;
            Ok(StructField {
                public,
                name,
                ty,
                span: p.finish(start),
            })
        })?;
        Ok(StructDecl {
            name,
            generics,
            fields,
        })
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
        let name = self.name()?;
        let generics = self.generic_names()?;
        let methods = self.methods(FunctionKind::Trait)?;
        Ok(TraitDecl {
            name,
            generics,
            methods,
        })
    }

    fn impl_decl(&mut self) -> Parse<ImplDecl> {
        self.bump();
        let trait_ty = self.ty()?;
        self.expect(TokenKind::For, "`for` between trait and implementing type")?;
        let target = self.ty()?;
        let methods = self.methods(FunctionKind::Impl)?;
        Ok(ImplDecl {
            trait_ty,
            target,
            methods,
        })
    }

    fn methods(&mut self, kind: FunctionKind) -> Parse<Vec<Method>> {
        use TokenKind::*;
        self.expect(LBrace, "`{` before methods")?;
        let mut methods = Vec::new();
        while !(self.at(RBrace) || self.at(Eof)) {
            let contracts = if self.directive_start() {
                let first = self.directive()?;
                self.contracts(first)?
            } else {
                (Vec::new(), Vec::new())
            };
            let method = self.function(contracts, kind)?;
            methods.push(method);
        }
        self.expect(RBrace, "`}` after methods")?;
        Ok(methods)
    }

    fn generic_names(&mut self) -> Parse<Vec<String>> {
        use TokenKind::*;
        if !self.eat(Lt) {
            return Ok(Vec::new());
        }
        let mut names = vec![self.name()?];
        while self.eat(Comma) {
            if self.at(Gt) || self.at(Ge) {
                break;
            }
            names.push(self.name()?);
        }
        self.type_gt()?;
        Ok(names)
    }

    fn function(
        &mut self,
        (mut requires, mut ensures): (Vec<Expr>, Vec<Expr>),
        kind: FunctionKind,
    ) -> Parse<Method> {
        use TokenKind::*;
        let start = self.peek().span;
        let unsafe_fn = self.eat(Unsafe);
        self.expect(Fn, "`fn` to declare a function")?;
        let name = self.name()?;
        let generics = self.generic_names()?;
        self.expect(LParen, "`(` after function name")?;
        let params = self.list(RParen, "`)` after parameters", |p| p.param(kind))?;
        if kind != FunctionKind::Free
            && let Some(receiver) = params.iter().skip(1).find(|param| param.name == "self")
        {
            self.error(receiver.span, "A receiver must be the first parameter");
            return Err(());
        }
        let ret = if self.eat(Arrow) {
            Some(self.ty()?)
        } else {
            Option::None
        };
        while matches!(self.peek().kind, Requires | Ensures) {
            let target = if self.bump().kind == Requires {
                &mut requires
            } else {
                &mut ensures
            };
            target.push(self.expr(0)?);
            self.eat(Semi);
        }
        let (has_body, body) = if kind == FunctionKind::Trait && self.eat(Semi) {
            (
                false,
                Block {
                    stmts: Vec::new(),
                    tail: Option::None,
                    span: self.previous,
                },
            )
        } else {
            (true, self.block()?)
        };
        Ok(Method {
            span: self.finish(start),
            has_body,
            function: Function {
                name,
                unsafe_fn,
                generics,
                params,
                ret,
                requires,
                ensures,
                body,
            },
        })
    }

    fn param(&mut self, kind: FunctionKind) -> Parse<Param> {
        use TokenKind::*;
        let start = self.peek().span;
        let pointer = kind != FunctionKind::Free && self.eat(Amp);
        let mutable = self.eat(Mut);
        let name = self.name()?;
        let ty = if kind != FunctionKind::Free && name == "self" && (pointer || !self.at(Colon)) {
            let inner = Type {
                kind: TypeKind::Named(vec!["Self".into()]),
                span: self.previous,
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
        parse: impl Fn(&mut Self) -> Parse<T>,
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
        self.nested(Self::type_inner)
    }

    fn array_type(&mut self, heap: bool) -> Parse<TypeKind> {
        use TokenKind::*;
        let start = self.expect(LBracket, "`[` to open array type")?.span;
        let inner = Box::new(self.ty()?);
        let len = if self.eat(Semi) {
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

    fn type_inner(&mut self) -> Parse<Type> {
        use TokenKind::*;
        let start = self.peek().span;
        let kind = match self.peek().kind {
            Amp => {
                self.bump();
                let mutable = self.eat(Mut);
                TypeKind::Pointer {
                    mutable,
                    inner: Box::new(self.ty()?),
                }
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
                self.expect(RParen, "`)` after `(` in unit type")?;
                TypeKind::Unit
            }
            Ident => {
                let path = self.path()?;
                if path.len() == 1 && path[0] == "Option" && self.eat(Lt) {
                    let inner = Box::new(self.ty()?);
                    self.type_gt()?;
                    TypeKind::Option(inner)
                } else if self.eat(Lt) {
                    let mut args = vec![self.ty()?];
                    while self.eat(Comma) {
                        if self.at(Gt) || self.at(Ge) {
                            break;
                        }
                        args.push(self.ty()?);
                    }
                    self.type_gt()?;
                    TypeKind::Generic(path, args)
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
        Ok(Type {
            kind,
            span: self.finish(start),
        })
    }

    fn block(&mut self) -> Parse<Block> {
        self.nested(Self::block_inner)
    }

    fn block_inner(&mut self) -> Parse<Block> {
        use TokenKind::*;
        let start = self.expect(LBrace, "`{` to open a block")?.span;
        let mut stmts = Vec::new();
        let mut tail = Option::None;
        while !(self.at(RBrace) || self.at(Eof) || self.item_start()) {
            if self.eat(Semi) {
                continue;
            }
            let before = self.at;
            if self.directive_start()
                || matches!(
                    self.peek().kind,
                    Let | Assert | Return | Break | Continue | While | Loop | For
                )
            {
                match self.stmt() {
                    Ok(stmt) => stmts.push(stmt),
                    Err(()) => self.recover_statement(before),
                }
                continue;
            }
            let expr = match self.expr(0) {
                Ok(expr) => expr,
                Err(()) => {
                    self.recover_statement(before);
                    continue;
                }
            };
            if self.eat(Semi) {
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
                    | ExprKind::Block(_)
                    | ExprKind::Unsafe(_)
                    | ExprKind::ComptimeBlock(_)
            ) {
                stmts.push(Stmt {
                    span: expr.span,
                    kind: StmtKind::Expr(expr),
                });
            } else {
                self.error(self.peek().span, "Expected `;` after expression");
                self.recover_statement(before);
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
        if self.at == before && !(self.at(RBrace) || self.at(Eof) || self.item_start()) {
            self.bump();
        }
        let mut depth = 0_usize;
        while !self.item_start() {
            if depth == 0 && self.directive_start() {
                break;
            }
            match self.peek().kind {
                Eof => break,
                RBrace if depth == 0 => break,
                Let | Assert | Return | Break | Continue | While | Loop | For | If | Unsafe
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
        while self.eat(TokenKind::Invariant) {
            invariants.push(self.expr(0)?);
            self.eat(TokenKind::Semi);
        }
        Ok(invariants)
    }

    fn directive_stmt(&mut self) -> Parse<Stmt> {
        use TokenKind::*;
        let first = self.directive()?;
        let start = first.span;
        let kind = match first.name.as_str() {
            "assert" => StmtKind::Assert(first.argument),
            "invariant" => {
                let mut invariants = vec![first.argument];
                while self.directive_start() && self.next(2) == Some(Invariant) {
                    invariants.push(self.directive()?.argument);
                }
                if self.eat(For) {
                    let kind = self.for_kind(invariants)?;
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
            "allocator" | "target" => {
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

    fn stmt(&mut self) -> Parse<Stmt> {
        use TokenKind::*;
        if self.directive_start() {
            return self.directive_stmt();
        }
        let start = self.peek().span;
        let kind = match self.bump().kind {
            Let => {
                let mutable = self.eat(Mut);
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
                StmtKind::Let {
                    name,
                    mutable,
                    ty,
                    init,
                }
            }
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
                let condition = self.expr(0)?;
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
            For => self.for_kind(Vec::new())?,
            _ => unreachable!("only statement starters are dispatched here"),
        };
        Ok(Stmt {
            kind,
            span: self.finish(start),
        })
    }

    fn for_kind(&mut self, invariants: Vec<Expr>) -> Parse<StmtKind> {
        let name = self.name()?;
        self.expect(TokenKind::In, "`in` after for binding")?;
        let iterable = self.expr(0)?;
        if self.at(TokenKind::DotDot) {
            self.error(
                self.peek().span,
                "Range quantifiers belong inside proof directives",
            );
            return Err(());
        }
        let body = self.block()?;
        Ok(StmtKind::For {
            name,
            iterable,
            invariants,
            body,
        })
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
                    let args = self.list(RParen, "`)` after arguments", |p| p.expr(0))?;
                    ExprKind::Call(Box::new(left), args)
                }
                LBracket if self.directive_start() => break,
                LBracket => {
                    self.bump();
                    let index = self.expr(0)?;
                    self.expect(RBracket, "`]` after index")?;
                    ExprKind::Index(Box::new(left), Box::new(index))
                }
                Dot => {
                    self.bump();
                    let name = self.name()?;
                    self.expect(LParen, "`(` after method name")?;
                    let args = self.list(RParen, "`)` after method arguments", |p| p.expr(0))?;
                    ExprKind::Method(Box::new(left), name, args)
                }
                token => {
                    let Some((left_power, right_power, op)) = infix(token) else {
                        break;
                    };
                    if left_power < minimum {
                        break;
                    }
                    self.bump();
                    let right = Box::new(self.expr(right_power)?);
                    match op {
                        Infix::Binary(op) => ExprKind::Binary(op, Box::new(left), right),
                        Infix::Assign(op) => ExprKind::Assign(op, Box::new(left), right),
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
                Some(LParen) => return true,
                Some(PathSep) => offset += 1,
                _ => return false,
            }
        }
        false
    }

    fn prefix(&mut self) -> Parse<Expr> {
        use TokenKind::*;
        let start = self.peek().span;
        let kind = match self.peek().kind {
            Integer => ExprKind::Int(self.integer()?),
            Char | Text => self.literal()?,
            Hash => {
                self.bump();
                if self.at(LBrace) {
                    ExprKind::ComptimeBlock(self.block()?)
                } else if self.stage_path_starts() {
                    let path = self.path()?;
                    let args = self.token_group(Delimiter::Parenthesis)?;
                    ExprKind::StageInvoke { path, args }
                } else {
                    ExprKind::Comptime(Box::new(self.expr(10)?))
                }
            }
            Quote => {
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
            Ident => ExprKind::Path(self.path()?),
            LParen => {
                self.bump();
                if self.eat(RParen) {
                    ExprKind::Unit
                } else {
                    let mut expr = self.expr(0)?;
                    self.expect(RParen, "`)` after expression")?;
                    expr.span = self.finish(start);
                    return Ok(expr);
                }
            }
            LBracket => {
                self.bump();
                ExprKind::Array(self.list(RBracket, "`]` after array elements", |p| p.expr(0))?)
            }
            For => {
                self.bump();
                let binder = self.name()?;
                self.expect(In, "`in` after proof binder")?;
                let lo = Box::new(self.expr(0)?);
                self.expect(DotDot, "`..` between proof range bounds")?;
                let hi = Box::new(self.expr(0)?);
                self.expect(LBrace, "`{` before quantified predicate")?;
                let predicate = Box::new(self.expr(0)?);
                self.expect(RBrace, "`}` after quantified predicate")?;
                ExprKind::Quantified {
                    binder,
                    start: lo,
                    end: hi,
                    predicate,
                }
            }
            LBrace => ExprKind::Block(self.block()?),
            Unsafe => {
                self.bump();
                ExprKind::Unsafe(self.block()?)
            }
            If => {
                self.bump();
                let condition = Box::new(self.expr(0)?);
                let then_block = self.block()?;
                let else_expr = if self.eat(Else) {
                    if !matches!(self.peek().kind, If | LBrace) {
                        self.error(self.peek().span, "Expected `if` or a block after `else`");
                        return Err(());
                    }
                    Some(Box::new(self.nested(Self::prefix)?))
                } else {
                    Option::None
                };
                ExprKind::If {
                    condition,
                    then_block,
                    else_expr,
                }
            }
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
            Minus | Bang | Tilde | Amp | Star => {
                let op = match self.bump().kind {
                    Minus => UnOp::Neg,
                    Bang => UnOp::Not,
                    Tilde => UnOp::Destroy,
                    Amp if self.eat(Mut) => UnOp::AddrMut,
                    Amp => UnOp::Addr,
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
        Or => (3, Infix::Binary(BinOp::Or)),
        And => (4, Infix::Binary(BinOp::And)),
        EqEq => (5, Infix::Binary(BinOp::Eq)),
        Ne => (5, Infix::Binary(BinOp::Ne)),
        Lt => (6, Infix::Binary(BinOp::Lt)),
        Le => (6, Infix::Binary(BinOp::Le)),
        Gt => (6, Infix::Binary(BinOp::Gt)),
        Ge => (6, Infix::Binary(BinOp::Ge)),
        Plus => (7, Infix::Binary(BinOp::Add)),
        Minus => (7, Infix::Binary(BinOp::Sub)),
        Star => (8, Infix::Binary(BinOp::Mul)),
        Slash => (8, Infix::Binary(BinOp::Div)),
        Percent => (8, Infix::Binary(BinOp::Rem)),
        _ => return Option::None,
    };
    let right = if power <= 2 { power } else { power + 1 };
    Some((power, right, op))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_declarative_macros_and_staged_invocation_token_trees() {
        let text = r#"
            pub macro query {
                ($a: type) => { Query::<$a>::new() }
                ($a: type, $b: type) => { Query::<($a, $b)>::new() }
                ($(($a: type)),*) => { $(#nested($a)),* }
            }
            fn f() {
                let items = #pkg::query(Player, [Item; 3]);
                let staged = #(1 + 2);
                let block = #{ 3 };
            }
        "#;
        let (module, diagnostics) = parse(4, text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Macro(declaration) = &module.items[0].kind else {
            panic!()
        };
        assert!(module.items[0].public);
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
        let ExprKind::StageInvoke { path, args } = &invoke.kind else {
            panic!()
        };
        assert_eq!(path, &["pkg", "query"]);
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
            [#Identifiable]
            [#script: { game::player }]
            [#derive: { Copy, Clone }]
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
        assert!(declaration.fields[0].public);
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
            "[#requires: { true && for j in 0..items.len() { for k in 0..j { items[k] > 0 } } }]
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
        assert!(matches!(end.kind, ExprKind::Method(_, ref name, _) if name == "len"));
        assert!(matches!(predicate.kind, ExprKind::Quantified { ref binder, .. } if binder == "k"));

        let (_, diagnostics) = parse(0, "fn f() { for j in 0..2 {} }");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("inside proof directives"))
        );
    }

    #[test]
    fn lex_tracks_utf8_errors_and_nested_comments() {
        let (tokens, diagnostics) = lex(3, "/*a /*b*/ c*/ café");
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
    fn parser_preserves_unsafe_block_spans_and_positions() {
        let source = "fn f() -> i32 { unsafe { 1; } unsafe { 2 } }";
        let (module, diagnostics) = parse(7, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else {
            panic!()
        };
        let StmtKind::Expr(statement) = &function.body.stmts[0].kind else {
            panic!()
        };
        assert!(matches!(&statement.kind, ExprKind::Unsafe(_)));
        assert_eq!(
            &source[statement.span.start..statement.span.end],
            "unsafe { 1; }"
        );
        let tail = function.body.tail.as_ref().unwrap();
        assert!(matches!(&tail.kind, ExprKind::Unsafe(_)));
        assert_eq!(tail.span.file, 7);
        assert_eq!(&source[tail.span.start..tail.span.end], "unsafe { 2 }");
        let (_, diagnostics) = parse(0, "fn f() { unsafe 3; }");
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    }

    #[test]
    fn parser_handles_unsafe_functions_and_assertions() {
        let source = "[#requires: { i < 2 }] pub unsafe fn f(i: usize) { [#assert: { i < 2 }] [#assert: { i != 3 }] } fn g() {}";
        let (module, diagnostics) = parse(2, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(module.items[0].public);
        let ItemKind::Function(primitive) = &module.items[0].kind else {
            panic!()
        };
        assert!(primitive.unsafe_fn);
        assert_eq!(primitive.requires.len(), 1);
        let first = &primitive.body.stmts[0];
        assert!(matches!(first.kind, StmtKind::Assert(_)));
        assert_eq!(
            &source[first.span.start..first.span.end],
            "[#assert: { i < 2 }]"
        );
        assert!(matches!(primitive.body.stmts[1].kind, StmtKind::Assert(_)));
        assert!(matches!(&module.items[1].kind, ItemKind::Function(f) if !f.unsafe_fn));
    }

    #[test]
    fn parser_recovers_assertions_and_preserves_next_unsafe_function() {
        let source = "fn broken() { assert ; assert true; unsafe fn recovered() {}";
        let (module, diagnostics) = parse(0, source);
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert_eq!(module.items.len(), 1);
        assert!(
            matches!(&module.items[0].kind, ItemKind::Function(f) if f.unsafe_fn && f.name == "recovered")
        );
    }

    #[test]
    fn parser_handles_modules_contracts_and_nested_options() {
        let source = "pub mod utilities { [#requires: { i < items.len() }] [#ensures: { true }] pub fn f(items: &[i32], i: usize) -> Option<i32> { let x: Option<Option<i32>>=None; items[i] } } use utilities::f as get;";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Module {
            body: Some(body), ..
        } = &module.items[0].kind
        else {
            panic!()
        };
        let ItemKind::Function(function) = &body.items[0].kind else {
            panic!()
        };
        assert!(body.items[0].public);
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
            [#allocator: { MyAllocator }]
            [#requires: { n > 0 }]
            [#ensures: { result > 0 }]
            fn run(n: i32) -> i32 {
                [#assert: { n > 0 }]
                [#invariant: { n > 0 }]
                [#invariant: { n < 100 }]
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
            matches!(&x.kind, ExprKind::Binary(BinOp::Add, left, _) if matches!(&left.kind, ExprKind::StageInvoke { path, args } if path == &["double"] && args.len() == 1))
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
            [#assert: { true }]
            [#requires: { true }]
            mod m {}
            fn f() {
                [#allocator: { A }]
                [#invariant: { true }]
                let value = 1;
                [#unknown: { value }]
                [#assert: { value == 1 }]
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
        assert!(matches!(function.body.stmts[0].kind, StmtKind::Let { .. }));
        assert!(matches!(function.body.stmts[1].kind, StmtKind::Assert(_)));
    }

    #[test]
    fn parser_handles_trait_contracts_and_storage_types() {
        let source = r#"
            pub trait Collection<T> {
                fn len(&self) -> usize;

                [#requires: { i < self.len() }]
                fn get(&self, i: usize) -> &T;
            }

            impl Collection<i32> for [i32; 3] {
                fn len(&self) -> usize { 3 }
                [#requires: { i < self.len() }]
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
