// SPDX-License-Identifier: GPL-3.0-or-later
//! HLSL abstract syntax used by the bounded SM5 compiler.
use crate::Diagnostic;

pub type Span = Diagnostic;

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Struct(StructDecl),
    CBuffer(CBuffer),
    Resource(Resource),
    Global(VarDecl),
    Function(Function),
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub ty: Type,
    pub name: String,
    pub semantic: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CBuffer {
    pub name: String,
    pub register: usize,
    pub fields: Vec<Field>,
    pub row_major: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Texture2D,
    Sampler,
    StructuredBuffer,
    RWStructuredBuffer,
    RWTexture2D,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resource {
    pub kind: ResourceKind,
    pub ty: Option<Type>,
    pub name: String,
    pub register: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VarDecl {
    pub ty: Type,
    pub name: String,
    pub array: Option<usize>,
    pub semantic: Option<String>,
    pub init: Option<Expr>,
    pub modifiers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub name: String,
    pub return_type: Type,
    pub return_semantic: Option<String>,
    pub params: Vec<Param>,
    pub body: Vec<Stmt>,
    pub numthreads: Option<[u32; 3]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub ty: Type,
    pub name: String,
    pub semantic: Option<String>,
    pub modifiers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    Void,
    Bool(u8),
    Int(u8),
    UInt(u8),
    Float(u8),
    Min16Float(u8),
    Matrix { rows: u8, cols: u8 },
    Array(Box<Type>, usize),
    Struct(String),
    Texture2D(Box<Type>),
    StructuredBuffer(Box<Type>),
    RWStructuredBuffer(Box<Type>),
    RWTexture2D(Box<Type>),
    SamplerState,
}

impl Type {
    pub fn components(&self) -> usize {
        match self {
            Self::Bool(n) | Self::Int(n) | Self::UInt(n) | Self::Float(n) | Self::Min16Float(n) => {
                (*n).into()
            }
            Self::Matrix { rows, cols } => *rows as usize * *cols as usize,
            Self::Array(element, _) => element.components(),
            _ => 1,
        }
    }
    pub fn scalar_kind(&self) -> ScalarKind {
        match self {
            Self::Bool(_) | Self::Int(_) => ScalarKind::Int,
            Self::UInt(_) => ScalarKind::UInt,
            Self::Array(element, _) => element.scalar_kind(),
            _ => ScalarKind::Float,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarKind {
    Bool,
    Int,
    UInt,
    Float,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Decl(VarDecl),
    Expr(Expr),
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Vec<Stmt>,
    },
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        step: Option<Expr>,
        body: Vec<Stmt>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    DoWhile {
        body: Vec<Stmt>,
        cond: Expr,
    },
    Return(Option<Expr>),
    Break,
    Continue,
    Discard,
    Block(Vec<Stmt>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Int(i64),
    UInt(u64),
    Float(f32),
    Bool(bool),
    Name(String),
    Call {
        name: String,
        args: Vec<Expr>,
    },
    Method {
        object: Box<Expr>,
        name: String,
        args: Vec<Expr>,
    },
    Construct {
        ty: Type,
        args: Vec<Expr>,
    },
    Member {
        object: Box<Expr>,
        name: String,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    Unary {
        op: String,
        expr: Box<Expr>,
    },
    Binary {
        op: String,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        yes: Box<Expr>,
        no: Box<Expr>,
    },
    Assign {
        op: String,
        target: Box<Expr>,
        value: Box<Expr>,
    },
    Cast {
        ty: Type,
        expr: Box<Expr>,
    },
}
