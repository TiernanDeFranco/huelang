use crate::{
    diag::Span,
    syntax::{AssignOp, BinOp},
};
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
    Char,
    Str,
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
    pub const I32: Self = Self::Int(Int {
        signed: true,
        bits: 32,
    });
    pub const USIZE: Self = Self::Int(Int {
        signed: false,
        bits: 64,
    });

    pub fn is_copy(&self) -> bool {
        match self {
            Self::Inline(inner, _) | Self::Option(inner) => inner.is_copy(),
            Self::Owner(_) | Self::HeapArray(_) | Self::Slice(_) | Self::Str => false,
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
            Self::Char => f.write_str("char"),
            Self::Str => f.write_str("str"),
            Self::Int(Int { signed, bits }) => {
                write!(f, "{}{bits}", if *signed { 'i' } else { 'u' })
            }
            Self::Inline(inner, n) => write!(f, "[{inner}; {n}]"),
            Self::HeapArray(inner) => write!(f, "@[{inner}]"),
            Self::Slice(inner) => write!(f, "[{inner}]"),
            Self::Owner(inner) => write!(f, "@{inner}"),
            Self::Ptr { mutable, inner } => {
                write!(f, "&{}{inner}", if *mutable { "mut " } else { "" })
            }
            Self::Option(inner) => write!(f, "Option<{inner}>"),
            Self::Error => f.write_str("<error>"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Type,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    Int(u128),
    Bool(bool),
    Char(char),
    Text(String),
    Comptime(Box<Expr>),
    ComptimeBlock(Box<Function>),
    None,
    Some(Box<Expr>),
    Unit,
    Local(usize),
    Array(Vec<Expr>),
    HeapArray(Vec<Expr>),
    Alloc(Box<Expr>),
    Borrow {
        mutable: bool,
        place: Box<Expr>,
    },
    Deref(Box<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Quantified {
        binder: usize,
        start: Box<Expr>,
        end: Box<Expr>,
        predicate: Box<Expr>,
    },
    Len(Box<Expr>),
    Push(Box<Expr>, Box<Expr>),
    Inner(Box<Expr>),
    Call(usize, Vec<Expr>),
    Slice(Box<Expr>),
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instr {
    pub kind: InstrKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstrKind {
    Live(usize, Option<Expr>),
    Eval(Expr),
    Assert(Expr),
    AssertProof(Expr),
    Store {
        place: Expr,
        value: Expr,
        op: AssignOp,
    },
    Destroy(Expr),
    End(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Terminator {
    Goto(usize),
    Branch {
        condition: Expr,
        yes: usize,
        no: usize,
    },
    Return(Expr),
    Unreachable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub instructions: Vec<Instr>,
    pub end: Terminator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub unsafe_fn: bool,
    pub params: Vec<Local>,
    pub ret: Type,
    pub span: Span,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub id: usize,
    pub signature: Signature,
    pub locals: Vec<Local>,
    pub blocks: Vec<Block>,
    pub unsafe_spans: Vec<Span>,
    pub trait_contract: Option<Span>,
    pub effects: Effects,
    pub callees: Vec<usize>,
    pub has_staging: bool,
}

/// Direct, conservative candidates from typed IR. Calls are listed separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Effects {
    pub may_read_pointee: bool,
    pub may_write_pointee: bool,
    pub may_allocate: bool,
    pub may_invalidate_heap: bool,
    pub may_return_pointer: bool,
}

impl Function {
    pub(crate) fn summarize(&mut self) {
        use std::collections::BTreeSet;

        let mut effects = Effects {
            may_return_pointer: contains_pointer(&self.signature.ret),
            may_invalidate_heap: self.locals.iter().any(|local| local.ty.needs_drop()),
            ..Effects::default()
        };
        let mut calls = BTreeSet::new();
        let mut staging = false;
        for block in &self.blocks {
            for instruction in &block.instructions {
                match &instruction.kind {
                    InstrKind::Live(_, Some(expr))
                    | InstrKind::Assert(expr)
                    | InstrKind::AssertProof(expr)
                    | InstrKind::Destroy(expr) => {
                        summarize_expr(expr, &mut effects, &mut calls, &mut staging);
                    }
                    InstrKind::Eval(expr) => {
                        effects.may_invalidate_heap |= expr.ty.needs_drop();
                        summarize_expr(expr, &mut effects, &mut calls, &mut staging);
                    }
                    InstrKind::Store { place, value, .. } => {
                        effects.may_write_pointee |= indirect(place);
                        summarize_expr(place, &mut effects, &mut calls, &mut staging);
                        summarize_expr(value, &mut effects, &mut calls, &mut staging);
                    }
                    InstrKind::Live(_, None) | InstrKind::End(_) => {}
                }
            }
            match &block.end {
                Terminator::Branch { condition, .. } | Terminator::Return(condition) => {
                    summarize_expr(condition, &mut effects, &mut calls, &mut staging);
                }
                Terminator::Goto(_) | Terminator::Unreachable => {}
            }
        }
        self.effects = effects;
        self.callees = calls.into_iter().collect();
        self.has_staging = staging;
    }
}

fn contains_pointer(ty: &Type) -> bool {
    match ty {
        Type::Ptr { .. } => true,
        Type::Option(inner)
        | Type::Inline(inner, _)
        | Type::Owner(inner)
        | Type::HeapArray(inner)
        | Type::Slice(inner) => contains_pointer(inner),
        _ => false,
    }
}

fn indirect(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Deref(_) => true,
        ExprKind::Index(base, _) => {
            matches!(base.ty, Type::Ptr { .. } | Type::HeapArray(_)) || indirect(base)
        }
        _ => false,
    }
}

fn summarize_expr(
    expr: &Expr,
    effects: &mut Effects,
    calls: &mut std::collections::BTreeSet<usize>,
    staging: &mut bool,
) {
    use ExprKind as E;
    effects.may_read_pointee |= indirect(expr);
    match &expr.kind {
        E::Call(id, args) => {
            calls.insert(*id);
            for arg in args {
                summarize_expr(arg, effects, calls, staging);
            }
        }
        E::Array(values) | E::HeapArray(values) => {
            effects.may_allocate |= matches!(expr.kind, E::HeapArray(_));
            for value in values {
                summarize_expr(value, effects, calls, staging);
            }
        }
        E::Comptime(_) | E::ComptimeBlock(_) => *staging = true,
        E::Some(value)
        | E::Alloc(value)
        | E::Deref(value)
        | E::Neg(value)
        | E::Not(value)
        | E::Len(value)
        | E::Inner(value)
        | E::Slice(value)
        | E::Borrow { place: value, .. } => {
            effects.may_allocate |= matches!(expr.kind, E::Alloc(_));
            effects.may_read_pointee |= matches!(expr.kind, E::Len(_) | E::Slice(_))
                && matches!(value.ty, Type::Ptr { .. } | Type::HeapArray(_));
            summarize_expr(value, effects, calls, staging);
        }
        E::Binary(_, left, right) | E::Index(left, right) | E::Push(left, right) => {
            if matches!(expr.kind, E::Push(..)) {
                effects.may_allocate = true;
                effects.may_invalidate_heap = true;
            }
            summarize_expr(left, effects, calls, staging);
            summarize_expr(right, effects, calls, staging);
        }
        E::Quantified {
            start,
            end,
            predicate,
            ..
        } => {
            summarize_expr(start, effects, calls, staging);
            summarize_expr(end, effects, calls, staging);
            summarize_expr(predicate, effects, calls, staging);
        }
        E::Int(_)
        | E::Bool(_)
        | E::Char(_)
        | E::Text(_)
        | E::None
        | E::Unit
        | E::Local(_)
        | E::Error => {}
    }
}

impl Effects {
    pub(crate) fn include(&mut self, callee: Self) {
        self.may_read_pointee |= callee.may_read_pointee;
        self.may_write_pointee |= callee.may_write_pointee;
        self.may_allocate |= callee.may_allocate;
        self.may_invalidate_heap |= callee.may_invalidate_heap;
        self.may_return_pointer |= callee.may_return_pointer;
    }
}
