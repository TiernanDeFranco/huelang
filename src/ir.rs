use crate::{diag::Span, syntax::{AssignOp, BinOp}};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Int {
    pub signed: bool,
    pub bits: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Unit,
    Bool,
    Int(Int),
    Inline(Box<Type>, usize),
    HeapArray(Box<Type>),
    Slice(Box<Type>),
    Owner(Box<Type>),
    Ptr { mutable: bool, inner: Box<Type> },
    Option(Box<Type>),
    Error,
}

impl Type {
    pub const I32: Self = Self::Int(Int { signed: true, bits: 32 });
    pub const USIZE: Self = Self::Int(Int { signed: false, bits: 64 });

    pub fn is_copy(&self) -> bool {
        match self {
            Self::Inline(inner, _) | Self::Option(inner) => inner.is_copy(),
            Self::Owner(_) | Self::HeapArray(_) | Self::Slice(_) => false,
            _ => true,
        }
    }

    pub fn needs_drop(&self) -> bool {
        match self {
            Self::Owner(_) | Self::HeapArray(_) => true,
            Self::Inline(inner, _) | Self::Option(inner) => inner.needs_drop(),
            _ => false,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unit => f.write_str("()"),
            Self::Bool => f.write_str("bool"),
            Self::Int(Int { signed, bits }) => write!(f, "{}{bits}", if *signed { 'i' } else { 'u' }),
            Self::Inline(inner, n) => write!(f, "[{inner}; {n}]"),
            Self::HeapArray(inner) => write!(f, "@[{inner}]"),
            Self::Slice(inner) => write!(f, "[{inner}]"),
            Self::Owner(inner) => write!(f, "@{inner}"),
            Self::Ptr { mutable, inner } => write!(f, "&{}{inner}", if *mutable { "mut " } else { "" }),
            Self::Option(inner) => write!(f, "Option<{inner}>"),
            Self::Error => f.write_str("<error>"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Type,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(u128),
    Bool(bool),
    None,
    Some(Box<Expr>),
    Unit,
    Local(usize),
    Array(Vec<Expr>),
    HeapArray(Vec<Expr>),
    Alloc(Box<Expr>),
    Borrow { mutable: bool, place: Box<Expr> },
    Deref(Box<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Len(Box<Expr>),
    Inner(Box<Expr>),
    Call(usize, Vec<Expr>),
    Slice(Box<Expr>),
    Error,
}

#[derive(Clone, Debug)]
pub struct Instr {
    pub kind: InstrKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum InstrKind {
    Live(usize, Option<Expr>),
    Eval(Expr),
    Store { place: Expr, value: Expr, op: AssignOp },
    Destroy(Expr),
    End(usize),
}

#[derive(Clone, Debug)]
pub enum Terminator {
    Goto(usize),
    Branch { condition: Expr, yes: usize, no: usize },
    Return(Expr),
    Unreachable,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub instructions: Vec<Instr>,
    pub end: Terminator,
}

#[derive(Clone, Debug)]
pub struct Local {
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Signature {
    pub name: String,
    pub params: Vec<Local>,
    pub ret: Type,
    pub span: Span,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
}

#[derive(Clone, Debug)]
pub struct Function {
    pub id: usize,
    pub signature: Signature,
    pub locals: Vec<Local>,
    pub blocks: Vec<Block>,
}
