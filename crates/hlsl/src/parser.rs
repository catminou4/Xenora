// SPDX-License-Identifier: GPL-3.0-or-later
//! Recursive-descent parser for the bounded HLSL SM5 surface.
use crate::Diagnostic;
use crate::ast::*;

#[derive(Clone, Debug, PartialEq)]
enum T {
    Ident(String, usize, usize),
    Number(String, usize, usize),
    Str(String, usize, usize),
    Punct(&'static str, usize, usize),
    End,
}

pub fn parse(source: &str, file: &str) -> Result<Module, Vec<Diagnostic>> {
    let mut p = P {
        t: lex(source),
        i: 0,
        file: file.to_owned(),
        errors: Vec::new(),
    };
    let mut items = Vec::new();
    while !p.end() {
        match p.item() {
            Ok(item) => items.push(item),
            Err(d) => {
                p.errors.push(d);
                p.recover();
                if p.errors.len() >= 16 {
                    break;
                }
            }
        }
    }
    if p.errors.is_empty() {
        Ok(Module { items })
    } else {
        Err(p.errors)
    }
}

struct P {
    t: Vec<T>,
    i: usize,
    file: String,
    errors: Vec<Diagnostic>,
}

impl P {
    fn end(&self) -> bool {
        matches!(self.peek(), T::End)
    }
    fn peek(&self) -> &T {
        self.t.get(self.i).unwrap_or(&T::End)
    }
    fn at(&self, p: &'static str) -> bool {
        matches!(self.peek(), T::Punct(x, _, _) if *x == p)
    }
    fn ident_at(&self, s: &str) -> bool {
        matches!(self.peek(), T::Ident(x, _, _) if x == s)
    }
    fn bump(&mut self) -> T {
        let t = self.peek().clone();
        if self.i < self.t.len() {
            self.i += 1
        }
        t
    }
    fn eat(&mut self, p: &'static str) -> bool {
        if self.at(p) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn eat_ident(&mut self, s: &str) -> bool {
        if self.ident_at(s) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn err(&self, message: impl Into<String>) -> Diagnostic {
        let (line, col) = match self.peek() {
            T::Ident(_, l, c) | T::Number(_, l, c) | T::Str(_, l, c) | T::Punct(_, l, c) => {
                (*l, *c)
            }
            T::End => (usize::MAX, 1),
        };
        Diagnostic::new(&self.file, line, col, message)
    }
    fn expect(&mut self, p: &'static str) -> Result<(), Diagnostic> {
        self.eat(p)
            .then_some(())
            .ok_or_else(|| self.err(format!("expected `{p}`")))
    }
    fn ident(&mut self) -> Result<String, Diagnostic> {
        match self.bump() {
            T::Ident(s, _, _) => Ok(s),
            _ => Err(self.err("expected identifier")),
        }
    }
    fn number(&mut self) -> Result<String, Diagnostic> {
        match self.bump() {
            T::Number(s, _, _) => Ok(s),
            _ => Err(self.err("expected number")),
        }
    }
    fn recover(&mut self) {
        while !self.end() && !self.at(";") && !self.at("}") {
            self.i += 1
        }
        self.eat(";");
    }

    fn item(&mut self) -> Result<Item, Diagnostic> {
        let mut attrs = Vec::new();
        while self.eat("[") {
            let name = self.ident()?;
            let mut args = Vec::new();
            if self.eat("(") {
                while !self.eat(")") {
                    args.push(self.number()?);
                    if !self.eat(",") {
                        self.expect(")")?;
                        break;
                    }
                }
            }
            self.expect("]")?;
            attrs.push((name, args));
        }
        let mut mods = Vec::new();
        while matches!(self.peek(), T::Ident(x, _, _) if matches!(x.as_str(),"static"|"const"|"groupshared"|"row_major"|"column_major"|"nointerpolation"|"noperspective"|"uniform"|"precise"))
        {
            if let T::Ident(x, _, _) = self.bump() {
                mods.push(x)
            }
        }
        if self.eat_ident("struct") {
            let name = self.ident()?;
            self.expect("{")?;
            let mut fields = Vec::new();
            while !self.eat("}") {
                let ty = self.ty()?;
                let fname = self.ident()?;
                let semantic = self.semantic()?;
                self.expect(";")?;
                fields.push(Field {
                    ty,
                    name: fname,
                    semantic,
                });
            }
            self.eat(";");
            return Ok(Item::Struct(StructDecl { name, fields }));
        }
        if self.eat_ident("cbuffer") || self.eat_ident("tbuffer") {
            let name = self.ident()?;
            let register = self.register('b')?.unwrap_or(0);
            self.expect("{")?;
            let mut fields = Vec::new();
            while !self.eat("}") {
                let mut row = None;
                if self.eat_ident("row_major") {
                    row = Some(true)
                } else if self.eat_ident("column_major") {
                    row = Some(false)
                }
                let ty = self.ty()?;
                let fname = self.ident()?;
                let mut array: Option<usize> = None;
                if self.eat("[") {
                    array = self.number()?.parse().ok();
                    self.expect("]")?
                }
                self.expect(";")?;
                if let Some(a) = array {
                    fields.push(Field {
                        ty: Type::Array(Box::new(ty), a),
                        name: fname,
                        semantic: row.map(|r| format!("row_major={r}")),
                    });
                } else {
                    fields.push(Field {
                        ty,
                        name: fname,
                        semantic: row.map(|r| format!("row_major={r}")),
                    });
                }
            }
            self.eat(";");
            return Ok(Item::CBuffer(CBuffer {
                name,
                register,
                fields,
                row_major: mods
                    .contains(&"row_major".into())
                    .then_some(true)
                    .or(mods.contains(&"column_major".into()).then_some(false)),
            }));
        }
        let ty = self.ty()?;
        if matches!(
            ty,
            Type::Texture2D(_)
                | Type::StructuredBuffer(_)
                | Type::RWStructuredBuffer(_)
                | Type::RWTexture2D(_)
                | Type::SamplerState
        ) {
            let name = self.ident()?;
            let kind = match ty {
                Type::Texture2D(_) => ResourceKind::Texture2D,
                Type::StructuredBuffer(_) => ResourceKind::StructuredBuffer,
                Type::RWStructuredBuffer(_) => ResourceKind::RWStructuredBuffer,
                Type::RWTexture2D(_) => ResourceKind::RWTexture2D,
                Type::SamplerState => ResourceKind::Sampler,
                _ => unreachable!(),
            };
            let inner = match ty {
                Type::Texture2D(t)
                | Type::StructuredBuffer(t)
                | Type::RWStructuredBuffer(t)
                | Type::RWTexture2D(t) => Some(*t),
                _ => None,
            };
            let register = self
                .register(match kind {
                    ResourceKind::Texture2D | ResourceKind::StructuredBuffer => 't',
                    ResourceKind::Sampler => 's',
                    _ => 'u',
                })?
                .unwrap_or(0);
            self.expect(";")?;
            return Ok(Item::Resource(Resource {
                kind,
                ty: inner,
                name,
                register,
            }));
        }
        let name = self.ident()?;
        if self.at("(") {
            let params = self.params()?;
            let return_semantic = self.semantic()?;
            self.expect("{")?;
            let body = self.block_body()?;
            let numthreads =
                attrs
                    .iter()
                    .find(|(n, _)| n == "numthreads")
                    .and_then(|(_, a)| match a.as_slice() {
                        [x, y, z] => Some([x.parse().ok()?, y.parse().ok()?, z.parse().ok()?]),
                        _ => None,
                    });
            return Ok(Item::Function(Function {
                name,
                return_type: ty,
                return_semantic,
                params,
                body,
                numthreads,
            }));
        }
        let mut array: Option<usize> = None;
        if self.eat("[") {
            array = self.number()?.parse().ok();
            self.expect("]")?
        }
        let semantic = self.semantic()?;
        let init = if self.eat("=") {
            Some(self.expr(0)?)
        } else {
            None
        };
        self.expect(";")?;
        Ok(Item::Global(VarDecl {
            ty,
            name,
            array,
            semantic,
            init,
            modifiers: mods,
        }))
    }

    fn ty(&mut self) -> Result<Type, Diagnostic> {
        let name = self.ident()?;
        let scalar = |kind: &str, n: u8| -> Option<Type> {
            match kind {
                "bool" => Some(Type::Bool(n)),
                "int" => Some(Type::Int(n)),
                "uint" => Some(Type::UInt(n)),
                "float" => Some(Type::Float(n)),
                "min16float" => Some(Type::Min16Float(n)),
                _ => None,
            }
        };
        if name == "void" {
            return Ok(Type::Void);
        }
        if name == "SamplerState" || name == "sampler" {
            return Ok(Type::SamplerState);
        }
        for base in ["min16float", "float", "uint", "int", "bool"] {
            if name == base {
                return scalar(base, 1).ok_or_else(|| self.err("bad type"));
            }
            if let Some(rest) = name.strip_prefix(base) {
                if rest.len() == 1 && matches!(rest.as_bytes()[0], b'2'..=b'4') {
                    return scalar(base, rest.as_bytes()[0] - b'0')
                        .ok_or_else(|| self.err("bad type"));
                }
                if let Some((r, c)) = rest.split_once('x')
                    && base == "float"
                    && r.len() == 1
                    && c.len() == 1
                {
                    return Ok(Type::Matrix {
                        rows: r.parse().map_err(|_| self.err("bad matrix"))?,
                        cols: c.parse().map_err(|_| self.err("bad matrix"))?,
                    });
                }
            }
        }
        for (prefix, make) in [
            (
                "RWStructuredBuffer",
                Type::RWStructuredBuffer as fn(Box<Type>) -> Type,
            ),
            ("RWTexture2D", Type::RWTexture2D as fn(Box<Type>) -> Type),
            (
                "StructuredBuffer",
                Type::StructuredBuffer as fn(Box<Type>) -> Type,
            ),
            ("Texture2D", Type::Texture2D as fn(Box<Type>) -> Type),
        ] {
            if name == prefix {
                let inner = if self.eat("<") {
                    let t = self.ty()?;
                    self.expect(">")?;
                    t
                } else {
                    Type::Float(4)
                };
                return Ok(make(Box::new(inner)));
            }
        }
        Ok(Type::Struct(name))
    }
    fn register(&mut self, letter: char) -> Result<Option<usize>, Diagnostic> {
        if !self.eat(":") {
            return Ok(None);
        }
        if !self.eat_ident("register") {
            return Err(self.err("expected register"));
        }
        self.expect("(")?;
        let text = self.ident()?;
        let Some(num) = text.strip_prefix(letter) else {
            return Err(self.err(format!("expected {letter} register")));
        };
        let n = num
            .parse()
            .map_err(|_| self.err("invalid register number"))?;
        self.expect(")")?;
        Ok(Some(n))
    }
    fn semantic(&mut self) -> Result<Option<String>, Diagnostic> {
        if self.eat(":") && !self.ident_at("register") && !self.ident_at("packoffset") {
            Ok(Some(self.ident()?))
        } else {
            Ok(None)
        }
    }
    fn params(&mut self) -> Result<Vec<Param>, Diagnostic> {
        self.expect("(")?;
        let mut params = Vec::new();
        if self.eat(")") {
            return Ok(params);
        }
        loop {
            let mut modifiers = Vec::new();
            while matches!(self.peek(), T::Ident(x,_,_) if matches!(x.as_str(),"in"|"out"|"inout"|"nointerpolation"|"noperspective"|"const"))
            {
                if let T::Ident(x, _, _) = self.bump() {
                    modifiers.push(x)
                }
            }
            let ty = self.ty()?;
            let name = self.ident()?;
            let semantic = self.semantic()?;
            params.push(Param {
                ty,
                name,
                semantic,
                modifiers,
            });
            if self.eat(")") {
                break;
            }
            self.expect(",")?;
        }
        Ok(params)
    }
    fn block_body(&mut self) -> Result<Vec<Stmt>, Diagnostic> {
        let mut out = Vec::new();
        while !self.eat("}") {
            if self.end() {
                return Err(self.err("unterminated block"));
            }
            out.push(self.stmt()?);
        }
        Ok(out)
    }
    fn stmt(&mut self) -> Result<Stmt, Diagnostic> {
        if self.eat("{") {
            return Ok(Stmt::Block(self.block_body()?));
        }
        if self.eat_ident("return") {
            let value = if self.eat(";") {
                None
            } else {
                let v = self.expr(0)?;
                self.expect(";")?;
                Some(v)
            };
            return Ok(Stmt::Return(value));
        }
        if self.eat_ident("break") {
            self.expect(";")?;
            return Ok(Stmt::Break);
        }
        if self.eat_ident("continue") {
            self.expect(";")?;
            return Ok(Stmt::Continue);
        }
        if self.eat_ident("discard") {
            self.expect(";")?;
            return Ok(Stmt::Discard);
        }
        if self.eat_ident("if") {
            self.expect("(")?;
            let cond = self.expr(0)?;
            self.expect(")")?;
            let then_body = vec![self.stmt()?];
            let else_body = if self.eat_ident("else") {
                vec![self.stmt()?]
            } else {
                Vec::new()
            };
            return Ok(Stmt::If {
                cond,
                then_body,
                else_body,
            });
        }
        if self.eat_ident("while") {
            self.expect("(")?;
            let cond = self.expr(0)?;
            self.expect(")")?;
            return Ok(Stmt::While {
                cond,
                body: vec![self.stmt()?],
            });
        }
        if self.eat_ident("do") {
            let body = vec![self.stmt()?];
            if !self.eat_ident("while") {
                return Err(self.err("expected while after do"));
            }
            self.expect("(")?;
            let cond = self.expr(0)?;
            self.expect(")")?;
            self.expect(";")?;
            return Ok(Stmt::DoWhile { body, cond });
        }
        if self.eat_ident("for") {
            self.expect("(")?;
            let init = if self.eat(";") {
                None
            } else {
                Some(Box::new(self.simple_stmt(true)?))
            };
            let cond = if self.eat(";") {
                None
            } else {
                let c = self.expr(0)?;
                self.expect(";")?;
                Some(c)
            };
            let step = if self.eat(")") {
                None
            } else {
                let s = self.expr(0)?;
                self.expect(")")?;
                Some(s)
            };
            return Ok(Stmt::For {
                init,
                cond,
                step,
                body: vec![self.stmt()?],
            });
        }
        if self.at_type_start() {
            let checkpoint = self.i;
            if let Ok(ty) = self.ty()
                && matches!(self.peek(), T::Ident(_, _, _))
            {
                let name = self.ident()?;
                let mut array = None;
                if self.eat("[") {
                    array = self.number()?.parse().ok();
                    self.expect("]")?
                }
                let semantic = self.semantic()?;
                let init = if self.eat("=") {
                    Some(self.expr(0)?)
                } else {
                    None
                };
                self.expect(";")?;
                return Ok(Stmt::Decl(VarDecl {
                    ty,
                    name,
                    array,
                    semantic,
                    init,
                    modifiers: Vec::new(),
                }));
            }
            self.i = checkpoint;
        }
        let expr = self.expr(0)?;
        self.expect(";")?;
        Ok(Stmt::Expr(expr))
    }
    fn simple_stmt(&mut self, in_for: bool) -> Result<Stmt, Diagnostic> {
        let _ = in_for;
        if self.at_type_start() {
            let ty = self.ty()?;
            let name = self.ident()?;
            let init = if self.eat("=") {
                Some(self.expr(0)?)
            } else {
                None
            };
            self.expect(";")?;
            return Ok(Stmt::Decl(VarDecl {
                ty,
                name,
                array: None,
                semantic: None,
                init,
                modifiers: Vec::new(),
            }));
        }
        let e = self.expr(0)?;
        self.expect(";")?;
        Ok(Stmt::Expr(e))
    }
    fn at_type_start(&self) -> bool {
        matches!(self.peek(),T::Ident(x,_,_) if !matches!(x.as_str(),"if"|"for"|"while"|"do"|"return"|"break"|"continue"|"discard"|"else"|"switch"|"case"))
    }

    fn expr(&mut self, min: u8) -> Result<Expr, Diagnostic> {
        let mut left = self.prefix()?;
        loop {
            if self.at("?") && min <= 1 {
                self.bump();
                let yes = self.expr(0)?;
                self.expect(":")?;
                let no = self.expr(1)?;
                left = Expr::Ternary {
                    cond: Box::new(left),
                    yes: Box::new(yes),
                    no: Box::new(no),
                };
                continue;
            }
            let (op, prec, assign) = match self.peek() {
                T::Punct("=", _, _) => ("=", 2, true),
                T::Punct("+=", _, _) => ("+=", 2, true),
                T::Punct("-=", _, _) => ("-=", 2, true),
                T::Punct("*=", _, _) => ("*=", 2, true),
                T::Punct("/=", _, _) => ("/=", 2, true),
                T::Punct("||", _, _) => ("||", 3, false),
                T::Punct("&&", _, _) => ("&&", 4, false),
                T::Punct("|", _, _) => ("|", 5, false),
                T::Punct("^", _, _) => ("^", 6, false),
                T::Punct("&", _, _) => ("&", 7, false),
                T::Punct("==", _, _) => ("==", 8, false),
                T::Punct("!=", _, _) => ("!=", 8, false),
                T::Punct("<", _, _) => ("<", 9, false),
                T::Punct(">", _, _) => (">", 9, false),
                T::Punct("<=", _, _) => ("<=", 9, false),
                T::Punct(">=", _, _) => (">=", 9, false),
                T::Punct("<<", _, _) => ("<<", 10, false),
                T::Punct(">>", _, _) => (">>", 10, false),
                T::Punct("+", _, _) => ("+", 11, false),
                T::Punct("-", _, _) => ("-", 11, false),
                T::Punct("*", _, _) => ("*", 12, false),
                T::Punct("/", _, _) => ("/", 12, false),
                T::Punct("%", _, _) => ("%", 12, false),
                _ => break,
            };
            if prec < min {
                break;
            }
            self.bump();
            let right = self.expr(if assign { prec } else { prec + 1 })?;
            left = if assign {
                Expr::Assign {
                    op: op.into(),
                    target: Box::new(left),
                    value: Box::new(right),
                }
            } else {
                Expr::Binary {
                    op: op.into(),
                    left: Box::new(left),
                    right: Box::new(right),
                }
            };
        }
        Ok(left)
    }
    fn prefix(&mut self) -> Result<Expr, Diagnostic> {
        if self.eat("!") {
            return Ok(Expr::Unary {
                op: "!".into(),
                expr: Box::new(self.prefix()?),
            });
        }
        if self.eat("-") {
            return Ok(Expr::Unary {
                op: "-".into(),
                expr: Box::new(self.prefix()?),
            });
        }
        if self.eat("+") {
            return self.prefix();
        }
        if self.eat("~") {
            return Ok(Expr::Unary {
                op: "~".into(),
                expr: Box::new(self.prefix()?),
            });
        }
        let mut e = self.primary()?;
        loop {
            if self.eat(".") {
                let name = self.ident()?;
                if self.at("(") {
                    let args = self.args()?;
                    e = Expr::Method {
                        object: Box::new(e),
                        name,
                        args,
                    };
                } else {
                    e = Expr::Member {
                        object: Box::new(e),
                        name,
                    };
                }
            } else if self.eat("[") {
                let index = self.expr(0)?;
                self.expect("]")?;
                e = Expr::Index {
                    object: Box::new(e),
                    index: Box::new(index),
                };
            } else if self.eat("++") {
                e = Expr::Assign {
                    op: "++post".into(),
                    target: Box::new(e),
                    value: Box::new(Expr::Int(1)),
                };
            } else if self.eat("--") {
                e = Expr::Assign {
                    op: "--post".into(),
                    target: Box::new(e),
                    value: Box::new(Expr::Int(1)),
                };
            } else {
                break;
            }
        }
        Ok(e)
    }
    fn primary(&mut self) -> Result<Expr, Diagnostic> {
        match self.bump() {
            T::Number(text, _, _) => {
                let clean = text.replace(['\'', '_'], "");
                if clean.contains('.') || clean.ends_with('f') || clean.ends_with('F') {
                    let v = clean
                        .trim_end_matches(['f', 'F'])
                        .parse::<f32>()
                        .map_err(|_| self.err("invalid float literal"))?;
                    Ok(Expr::Float(v))
                } else if clean.starts_with("0x") || clean.starts_with("0X") {
                    let v =
                        u64::from_str_radix(clean[2..].trim_end_matches(['u', 'U', 'l', 'L']), 16)
                            .map_err(|_| self.err("invalid integer literal"))?;
                    Ok(Expr::UInt(v))
                } else {
                    let v = clean
                        .trim_end_matches(['u', 'U', 'l', 'L'])
                        .parse::<i64>()
                        .map_err(|_| self.err("invalid integer literal"))?;
                    Ok(Expr::Int(v))
                }
            }
            T::Ident(name, _, _) if name == "true" => Ok(Expr::Bool(true)),
            T::Ident(name, _, _) if name == "false" => Ok(Expr::Bool(false)),
            T::Ident(name, _, _) if self.at("(") => {
                let args = self.args()?;
                if let Some(ty) = type_from_name(&name) {
                    Ok(Expr::Construct { ty, args })
                } else {
                    Ok(Expr::Call { name, args })
                }
            }
            T::Ident(name, _, _) => Ok(Expr::Name(name)),
            T::Punct("(", _, _) => {
                let checkpoint = self.i;
                if let Some(ty) = self.paren_type()
                    && matches!(self.peek(), T::Punct(")", _, _))
                {
                    self.bump();
                    return Ok(Expr::Cast {
                        ty,
                        expr: Box::new(self.prefix()?),
                    });
                }
                self.i = checkpoint;
                let e = self.expr(0)?;
                self.expect(")")?;
                Ok(e)
            }
            other => {
                if !matches!(other, T::End) {
                    self.i = self.i.saturating_sub(1)
                };
                Err(self.err("expected expression"))
            }
        }
    }
    fn paren_type(&mut self) -> Option<Type> {
        if let T::Ident(name, _, _) = self.peek().clone() {
            let t = type_from_name(&name);
            if t.is_some() {
                self.i += 1
            };
            t
        } else {
            None
        }
    }
    fn args(&mut self) -> Result<Vec<Expr>, Diagnostic> {
        self.expect("(")?;
        let mut args = Vec::new();
        if self.eat(")") {
            return Ok(args);
        }
        loop {
            args.push(self.expr(0)?);
            if self.eat(")") {
                break;
            }
            self.expect(",")?
        }
        Ok(args)
    }
}

fn type_from_name(name: &str) -> Option<Type> {
    match name {
        "bool" => Some(Type::Bool(1)),
        "bool2" => Some(Type::Bool(2)),
        "bool3" => Some(Type::Bool(3)),
        "bool4" => Some(Type::Bool(4)),
        "int" => Some(Type::Int(1)),
        "int2" => Some(Type::Int(2)),
        "int3" => Some(Type::Int(3)),
        "int4" => Some(Type::Int(4)),
        "uint" => Some(Type::UInt(1)),
        "uint2" => Some(Type::UInt(2)),
        "uint3" => Some(Type::UInt(3)),
        "uint4" => Some(Type::UInt(4)),
        "float" => Some(Type::Float(1)),
        "float2" => Some(Type::Float(2)),
        "float3" => Some(Type::Float(3)),
        "float4" => Some(Type::Float(4)),
        "min16float" => Some(Type::Min16Float(1)),
        "float3x3" => Some(Type::Matrix { rows: 3, cols: 3 }),
        "float4x4" => Some(Type::Matrix { rows: 4, cols: 4 }),
        _ => None,
    }
}

fn lex(source: &str) -> Vec<T> {
    let b = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let (mut line, mut col) = (1usize, 1usize);
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            i += 1;
            line += 1;
            col = 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            col += 1;
            continue;
        }
        if b.get(i..i + 2) == Some(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1
            }
            continue;
        }
        if b.get(i..i + 2) == Some(b"/*") {
            i += 2;
            while i + 1 < b.len() && b.get(i..i + 2) != Some(b"*/") {
                if b[i] == b'\n' {
                    line += 1;
                    col = 1
                } else {
                    col += 1
                }
                i += 1
            }
            i = (i + 2).min(b.len());
            continue;
        }
        let (l, c0) = (line, col);
        if c == b'"' || c == b'\'' {
            let q = c;
            let start = i;
            i += 1;
            while i < b.len() {
                if b[i] == b'\\' {
                    i += 2
                } else if b[i] == q {
                    i += 1;
                    break;
                } else {
                    if b[i] == b'\n' {
                        line += 1;
                        col = 1
                    }
                    i += 1
                }
            }
            out.push(T::Str(
                String::from_utf8_lossy(&b[start..i]).into_owned(),
                l,
                c0,
            ));
            continue;
        }
        if c == b'_' || c.is_ascii_alphabetic() {
            let start = i;
            i += 1;
            while i < b.len() && (b[i] == b'_' || b[i].is_ascii_alphanumeric()) {
                i += 1
            }
            col += i - start;
            out.push(T::Ident(
                String::from_utf8_lossy(&b[start..i]).into_owned(),
                l,
                c0,
            ));
            continue;
        }
        if c.is_ascii_digit() || c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            let start = i;
            i += 1;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'.' | b'_' | b'\''))
            {
                i += 1
            }
            col += i - start;
            out.push(T::Number(
                String::from_utf8_lossy(&b[start..i]).into_owned(),
                l,
                c0,
            ));
            continue;
        }
        let two = if i + 1 < b.len() {
            std::str::from_utf8(&b[i..i + 2]).unwrap_or("")
        } else {
            ""
        };
        if let Some(op) = [
            "++", "--", "+=", "-=", "*=", "/=", "%=", "==", "!=", "<=", ">=", "&&", "||", "<<",
            ">>", "->",
        ]
        .into_iter()
        .find(|op| *op == two)
        {
            out.push(T::Punct(op, l, c0));
            i += 2;
            col += 2;
            continue;
        }
        if let Some(op) = match c {
            b'=' => Some("="),
            b'+' => Some("+"),
            b'-' => Some("-"),
            b'*' => Some("*"),
            b'/' => Some("/"),
            b'%' => Some("%"),
            b'(' => Some("("),
            b')' => Some(")"),
            b'{' => Some("{"),
            b'}' => Some("}"),
            b'[' => Some("["),
            b']' => Some("]"),
            b';' => Some(";"),
            b',' => Some(","),
            b'.' => Some("."),
            b':' => Some(":"),
            b'?' => Some("?"),
            b'<' => Some("<"),
            b'>' => Some(">"),
            b'!' => Some("!"),
            b'~' => Some("~"),
            b'&' => Some("&"),
            b'|' => Some("|"),
            b'^' => Some("^"),
            _ => None,
        } {
            out.push(T::Punct(op, l, c0));
            i += 1;
            col += 1;
            continue;
        }
        i += 1;
        col += 1;
    }
    out.push(T::End);
    out
}
