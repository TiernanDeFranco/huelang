use crate::diag::{Diagnostic, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenKind {
    Ident, Integer,
    Let, Mut, Fn, Return, If, Else, While, Loop, For, In, Break, Continue,
    Mod, Use, As, Pub, Requires, Ensures, Invariant, True, False, None,
    LParen, RParen, LBrace, RBrace, LBracket, RBracket,
    Colon, PathSep, Semi, Comma, Dot, Arrow, At, Tilde,
    Plus, Minus, Star, Slash, Percent, Amp, And, Or, Bang,
    Eq, EqEq, Ne, Lt, Le, Gt, Ge, Coalesce,
    AddEq, SubEq, MulEq, DivEq, RemEq, Invalid, Eof,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub fn lex(file: usize, text: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    use TokenKind::*;
    let bytes = text.as_bytes();
    let mut tokens = Vec::with_capacity(bytes.len() / 4 + 1);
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
                while bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
                    i += 1;
                }
                match &text[start..i] {
                    "let" => Let, "mut" => Mut, "fn" => Fn, "return" => Return,
                    "if" => If, "else" => Else, "while" => While, "loop" => Loop,
                    "for" => For, "in" => In, "break" => Break, "continue" => Continue,
                    "mod" => Mod, "use" => Use, "as" => As, "pub" => Pub,
                    "requires" => Requires, "ensures" => Ensures, "invariant" => Invariant,
                    "true" => True, "false" => False, "None" => None, _ => Ident,
                }
            }
            b if b.is_ascii_digit() => {
                while bytes.get(i).is_some_and(|b| b.is_ascii_digit() || *b == b'_') {
                    i += 1;
                }
                Integer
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
                        (b'/', Some(b'*')) => { depth += 1; i += 2; }
                        (b'*', Some(b'/')) => { depth -= 1; i += 2; }
                        _ => i += 1,
                    }
                }
                if depth != 0 {
                    errors.push(Diagnostic::error("HUE-L002", "Unterminated block comment", Span { file, start, end: i }));
                }
                continue;
            }
            b':' if following == b':' => { i += 1; PathSep }
            b'-' if following == b'>' => { i += 1; Arrow }
            b'&' if following == b'&' => { i += 1; And }
            b'|' if following == b'|' => { i += 1; Or }
            b'?' if following == b'?' => { i += 1; Coalesce }
            b'=' if following == b'=' => { i += 1; EqEq }
            b'!' if following == b'=' => { i += 1; Ne }
            b'<' if following == b'=' => { i += 1; Le }
            b'>' if following == b'=' => { i += 1; Ge }
            b'+' if following == b'=' => { i += 1; AddEq }
            b'-' if following == b'=' => { i += 1; SubEq }
            b'*' if following == b'=' => { i += 1; MulEq }
            b'/' if following == b'=' => { i += 1; DivEq }
            b'%' if following == b'=' => { i += 1; RemEq }
            b'(' => LParen, b')' => RParen, b'{' => LBrace, b'}' => RBrace,
            b'[' => LBracket, b']' => RBracket, b':' => Colon, b';' => Semi,
            b',' => Comma, b'.' => Dot, b'@' => At, b'~' => Tilde,
            b'+' => Plus, b'-' => Minus, b'*' => Star, b'/' => Slash,
            b'%' => Percent, b'&' => Amp, b'!' => Bang, b'=' => Eq,
            b'<' => Lt, b'>' => Gt,
            _ => {
                let character = text[start..].chars().next().expect("character boundary");
                i = start + character.len_utf8();
                errors.push(Diagnostic::error("HUE-L001", format!("Unexpected character {character:?}"), Span { file, start, end: i }));
                Invalid
            }
        };
        tokens.push(Token { kind, span: Span { file, start, end: i } });
    }
    tokens.push(Token { kind: Eof, span: Span { file, start: i, end: i } });
    (tokens, errors)
}

#[derive(Debug, Clone)]
pub struct Module {
    pub items: Vec<Item>,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub public: bool,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ItemKind {
    Function(Function),
    Module { name: String, body: Option<Module> },
    Use { path: Vec<String>, alias: Option<String> },
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub mutable: bool,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum TypeKind {
    Named(Vec<String>),
    Unit,
    InlineArray(Box<Type>, usize),
    HeapArray(Box<Type>),
    Slice(Box<Type>),
    Option(Box<Type>),
    Pointer { mutable: bool, inner: Box<Type> },
    Error,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum StmtKind {
    Let { name: String, mutable: bool, ty: Option<Type>, init: Option<Expr> },
    Expr(Expr),
    Return(Option<Expr>),
    Break,
    Continue,
    While { condition: Expr, invariants: Vec<Expr>, body: Block },
    Loop { invariants: Vec<Expr>, body: Block },
    For { name: String, iterable: Expr, body: Block },
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Int(u128),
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
    Block(Block),
    If { condition: Box<Expr>, then_block: Block, else_expr: Option<Box<Expr>> },
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp { Neg, Not, Alloc, Destroy, Addr, AddrMut, Deref }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp { Add, Sub, Mul, Div, Rem, Eq, Ne, Lt, Le, Gt, Ge, And, Or, Coalesce }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp { Set, Add, Sub, Mul, Div, Rem }

pub fn parse(file: usize, text: &str) -> (Module, Vec<Diagnostic>) {
    let (tokens, mut errors) = lex(file, text);
    let (module, parse_errors) = parse_tokens(&tokens, text);
    errors.extend(parse_errors);
    (module, errors)
}

pub fn parse_tokens(tokens: &[Token], text: &str) -> (Module, Vec<Diagnostic>) {
    let Some(first) = tokens.first() else {
        return (Module { items: Vec::new() }, Vec::new());
    };
    let mut parser = Parser { tokens, text, at: 0, previous: first.span, virtual_token: None, errors: Vec::new(), depth: 0 };
    let module = parser.module(false);
    (module, parser.errors)
}

type Parse<T> = Result<T, ()>;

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
                span: Span { start: self.text.len(), end: self.text.len(), ..self.previous },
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
        self.errors.push(Diagnostic::error("HUE-P001", message, span));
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
        let value = digits.iter().filter(|&&b| b != b'_').try_fold(0_u128, |value, &b| {
            value.checked_mul(10)?.checked_add(u128::from(b - b'0'))
        });
        value.ok_or_else(|| {
            self.error(token.span, "Integer literal exceeds the supported 128-bit literal range");
        })
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        if self.depth >= 128 {
            self.error(self.peek().span, "Syntax nesting exceeds the supported limit");
            return Err(());
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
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
                    while !matches!(self.peek().kind, Eof | Fn | Pub | Mod | Use | RBrace) {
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
        let public = self.eat(Pub);
        let kind = match self.peek().kind {
            Fn => ItemKind::Function(self.function()?),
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
                let path = self.path()?;
                let alias = if self.eat(As) { Some(self.name()?) } else { Option::None };
                self.expect(Semi, "`;` after import")?;
                ItemKind::Use { path, alias }
            }
            kind => {
                if kind != Invalid {
                    self.error(self.peek().span, "Expected `fn`, `mod`, or `use`");
                }
                return Err(());
            }
        };
        Ok(Item { public, kind, span: self.finish(start) })
    }

    fn function(&mut self) -> Parse<Function> {
        use TokenKind::*;
        self.bump();
        let name = self.name()?;
        self.expect(LParen, "`(` after function name")?;
        let params = self.list(RParen, "`)` after parameters", |p| {
            let start = p.peek().span;
            let mutable = p.eat(Mut);
            let name = p.name()?;
            p.expect(Colon, "`:` after parameter name")?;
            let ty = p.ty()?;
            Ok(Param { name, mutable, ty, span: p.finish(start) })
        })?;
        let ret = if self.eat(Arrow) { Some(self.ty()?) } else { Option::None };
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        while matches!(self.peek().kind, Requires | Ensures) {
            let target = if self.bump().kind == Requires { &mut requires } else { &mut ensures };
            target.push(self.expr(0)?);
            self.eat(Semi);
        }
        let body = self.block()?;
        Ok(Function { name, params, ret, requires, ensures, body })
    }

    fn list<T>(&mut self, close: TokenKind, spelling: &str, parse: impl Fn(&mut Self) -> Parse<T>) -> Parse<Vec<T>> {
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
            let span = Span { start: token.span.start + 1, ..token.span };
            self.virtual_token = Some(Token { kind: Eq, span });
            return Ok(());
        }
        self.expect(Gt, "`>` after option type")?;
        Ok(())
    }

    fn ty(&mut self) -> Parse<Type> {
        self.nested(Self::type_inner)
    }

    fn type_inner(&mut self) -> Parse<Type> {
        use TokenKind::*;
        let start = self.peek().span;
        let kind = match self.peek().kind {
            Amp => {
                self.bump();
                let mutable = self.eat(Mut);
                TypeKind::Pointer { mutable, inner: Box::new(self.ty()?) }
            }
            At => {
                self.bump();
                self.expect(LBracket, "`[` after `@` in array type")?;
                let inner = Box::new(self.ty()?);
                self.expect(RBracket, "`]` after array element type")?;
                TypeKind::HeapArray(inner)
            }
            LBracket => {
                self.bump();
                let inner = Box::new(self.ty()?);
                let kind = if self.eat(Semi) {
                    let len = self.integer()?;
                    let len = usize::try_from(len).map_err(|_| {
                        self.error(self.previous, "Array length exceeds the frontend size limit");
                    })?;
                    TypeKind::InlineArray(inner, len)
                } else {
                    TypeKind::Slice(inner)
                };
                self.expect(RBracket, "`]` after array type")?;
                kind
            }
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
        Ok(Type { kind, span: self.finish(start) })
    }

    fn block(&mut self) -> Parse<Block> {
        self.nested(Self::block_inner)
    }

    fn block_inner(&mut self) -> Parse<Block> {
        use TokenKind::*;
        let start = self.expect(LBrace, "`{` to open a block")?.span;
        let mut stmts = Vec::new();
        let mut tail = Option::None;
        while !matches!(self.peek().kind, RBrace | Eof | Fn | Mod | Use | Pub) {
            if self.eat(Semi) {
                continue;
            }
            let before = self.at;
            if matches!(self.peek().kind, Let | Return | Break | Continue | While | Loop | For) {
                match self.stmt() {
                    Ok(stmt) => stmts.push(stmt),
                    Err(()) => self.recover_statement(before),
                }
                continue;
            }
            let expr = match self.expr(0) {
                Ok(expr) => expr,
                Err(()) => { self.recover_statement(before); continue; }
            };
            if self.eat(Semi) {
                stmts.push(Stmt { span: self.finish(expr.span), kind: StmtKind::Expr(expr) });
            } else if self.at(RBrace) {
                tail = Some(Box::new(expr));
                break;
            } else if matches!(expr.kind, ExprKind::If { .. } | ExprKind::Block(_)) {
                stmts.push(Stmt { span: expr.span, kind: StmtKind::Expr(expr) });
            } else {
                self.error(self.peek().span, "Expected `;` after expression");
                self.recover_statement(before);
            }
        }
        self.expect(RBrace, "`}` after block")?;
        Ok(Block { stmts, tail, span: self.finish(start) })
    }

    fn recover_statement(&mut self, before: usize) {
        use TokenKind::*;
        if self.at == before && !matches!(self.peek().kind, RBrace | Eof | Fn | Use | Mod | Pub) {
            self.bump();
        }
        let mut depth = 0_usize;
        loop {
            match self.peek().kind {
                Eof | Fn | Use | Mod | Pub => break,
                RBrace if depth == 0 => break,
                Let | Return | Break | Continue | While | Loop | For | If if depth == 0 => break,
                Semi if depth == 0 => { self.bump(); break; }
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

    fn stmt(&mut self) -> Parse<Stmt> {
        use TokenKind::*;
        let start = self.peek().span;
        let kind = match self.bump().kind {
            Let => {
                let mutable = self.eat(Mut);
                let name = self.name()?;
                let ty = if self.eat(Colon) { Some(self.ty()?) } else { Option::None };
                let init = if self.eat(Eq) { Some(self.expr(0)?) } else { Option::None };
                self.expect(Semi, "`;` after binding")?;
                StmtKind::Let { name, mutable, ty, init }
            }
            Return => {
                let value = if self.at(Semi) { Option::None } else { Some(self.expr(0)?) };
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
                StmtKind::While { condition, invariants, body }
            }
            Loop => {
                let invariants = self.invariants()?;
                let body = self.block()?;
                StmtKind::Loop { invariants, body }
            }
            For => {
                let name = self.name()?;
                self.expect(In, "`in` after for binding")?;
                let iterable = self.expr(0)?;
                let body = self.block()?;
                StmtKind::For { name, iterable, body }
            }
            _ => unreachable!("only statement starters are dispatched here"),
        };
        Ok(Stmt { kind, span: self.finish(start) })
    }

    fn expr(&mut self, minimum: u8) -> Parse<Expr> {
        self.nested(|p| p.expr_inner(minimum))
    }

    fn expr_inner(&mut self, minimum: u8) -> Parse<Expr> {
        use TokenKind::*;
        let mut left = self.prefix()?;
        loop {
            let start = left.span;
            let kind = match self.peek().kind {
                LParen => {
                    self.bump();
                    let args = self.list(RParen, "`)` after arguments", |p| p.expr(0))?;
                    ExprKind::Call(Box::new(left), args)
                }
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
                    let Some((left_power, right_power, op)) = infix(token) else { break };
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
            left = Expr { kind, span: self.finish(start) };
        }
        Ok(left)
    }

    fn prefix(&mut self) -> Parse<Expr> {
        use TokenKind::*;
        let start = self.peek().span;
        let kind = match self.peek().kind {
            Integer => ExprKind::Int(self.integer()?),
            True => { self.bump(); ExprKind::Bool(true) }
            False => { self.bump(); ExprKind::Bool(false) }
            None => { self.bump(); ExprKind::None }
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
            LBrace => ExprKind::Block(self.block()?),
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
                ExprKind::If { condition, then_block, else_expr }
            }
            At => {
                self.bump();
                if self.eat(LBracket) {
                    ExprKind::HeapArray(self.list(RBracket, "`]` after heap array elements", |p| p.expr(0))?)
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
        Ok(Expr { kind, span: self.finish(start) })
    }
}

enum Infix { Binary(BinOp), Assign(AssignOp) }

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
    fn lex_tracks_utf8_errors_and_nested_comments() {
        let (tokens, diagnostics) = lex(3, "/*a /*b*/ c*/ café");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(tokens[0].kind, TokenKind::Ident);
        assert_eq!(tokens[1].kind, TokenKind::Invalid);
        assert_eq!(tokens[1].span, Span { file: 3, start: 17, end: 19 });
        assert_eq!(tokens[2].span.start, 19);
    }

    #[test]
    fn parser_preserves_precedence_and_coalesce_associativity() {
        let (module, diagnostics) = parse(0, "fn f() { *a[0] += x ?? y ?? 1 + 2 * 3; }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Function(function) = &module.items[0].kind else { panic!() };
        let StmtKind::Expr(expr) = &function.body.stmts[0].kind else { panic!() };
        let ExprKind::Assign(AssignOp::Add, place, value) = &expr.kind else { panic!() };
        assert!(matches!(&place.kind, ExprKind::Unary(UnOp::Deref, inner) if matches!(&inner.kind, ExprKind::Index(..))));
        let ExprKind::Binary(BinOp::Coalesce, _, rest) = &value.kind else { panic!() };
        let ExprKind::Binary(BinOp::Coalesce, _, rest) = &rest.kind else { panic!() };
        let ExprKind::Binary(BinOp::Add, _, product) = &rest.kind else { panic!() };
        assert!(matches!(&product.kind, ExprKind::Binary(BinOp::Mul, _, _)));
    }

    #[test]
    fn parser_recovers_to_following_statements_and_items() {
        let (module, diagnostics) = parse(0, "fn a() { let = 1; let b = ; let c = 5; } fn b() {}");
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert_eq!(module.items.len(), 2);
        let ItemKind::Function(function) = &module.items[0].kind else { panic!() };
        assert_eq!(function.body.stmts.len(), 1);
    }

    #[test]
    fn parser_handles_modules_contracts_and_nested_options() {
        let source = "pub mod utilities { pub fn f(items: &[i32], i: usize) -> Option<i32> requires i < items.len() ensures true { let x: Option<Option<i32>>=None; items[i] } } use utilities::f as get;";
        let (module, diagnostics) = parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let ItemKind::Module { body: Some(body), .. } = &module.items[0].kind else { panic!() };
        let ItemKind::Function(function) = &body.items[0].kind else { panic!() };
        assert!(body.items[0].public);
        assert_eq!(function.requires.len(), 1);
        assert_eq!(function.ensures.len(), 1);
        assert!(matches!(&module.items[1].kind, ItemKind::Use { alias: Some(alias), .. } if alias == "get"));
    }
}