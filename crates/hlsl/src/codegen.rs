// SPDX-License-Identifier: GPL-3.0-or-later
//! Lowering of the bounded HLSL AST to Shader Model 5 tokens and DXBC chunks.
use crate::ast::*;
use crate::emit_dxbc::{chunk, cstring, push_u32};
use crate::sema::Program;
use crate::{Diagnostic, Target};
use std::collections::BTreeMap;
use xenora_dxbc::container::Container;

const OP_ADD: u16 = 0;
const OP_AND: u16 = 1;
const OP_BREAK: u16 = 2;
const OP_BREAKC: u16 = 3;
const OP_ABS: u16 = 5;
const OP_CONTINUE: u16 = 7;
const OP_DISCARD: u16 = 13;
const OP_DIV: u16 = 14;
const OP_DP2: u16 = 15;
const OP_DP3: u16 = 16;
const OP_DP4: u16 = 17;
const OP_ELSE: u16 = 18;
const OP_ENDIF: u16 = 21;
const OP_ENDLOOP: u16 = 22;
const OP_FTOI: u16 = 27;
const OP_FTOU: u16 = 28;
const OP_IADD: u16 = 30;
const OP_IF: u16 = 31;
const OP_IEQ: u16 = 32;
const OP_IGE: u16 = 33;
const OP_ILT: u16 = 34;
const OP_IMAD: u16 = 35;
const OP_IMAX: u16 = 36;
const OP_IMIN: u16 = 37;
const OP_INE: u16 = 39;
const OP_INEG: u16 = 40;
const OP_ISHL: u16 = 41;
const OP_ISHR: u16 = 42;
const OP_ITOF: u16 = 43;
const OP_LOOP: u16 = 48;
const OP_FLT: u16 = 49;
const OP_MAD: u16 = 50;
const OP_MIN: u16 = 51;
const OP_MAX: u16 = 52;
const OP_MOV: u16 = 54;
const OP_MOVC: u16 = 55;
const OP_MUL: u16 = 56;
const OP_RET: u16 = 62;
const OP_ROUND_NE: u16 = 64;
const OP_ROUND_NI: u16 = 65;
const OP_ROUND_PI: u16 = 66;
const OP_ROUND_Z: u16 = 67;
const OP_RSQ: u16 = 68;
const OP_SAMPLE: u16 = 69;
const OP_SQRT: u16 = 75;
const OP_ULT: u16 = 79;
const OP_UGE: u16 = 80;
const OP_USHR: u16 = 85;
const OP_UTOF: u16 = 86;
const OP_XOR: u16 = 87;
const OP_OR: u16 = 60;
const OP_NOT: u16 = 59;
const OP_LD_STRUCTURED: u16 = 167;
const OP_STORE_STRUCTURED: u16 = 168;
const OP_SYNC: u16 = 190;

const DCL_RESOURCE_TEXTURE2D: u16 = 88;
const DCL_CB: u16 = 89;
const DCL_SAMPLER: u16 = 90;
const DCL_INPUT: u16 = 95;
const DCL_INPUT_PS: u16 = 98;
const DCL_OUTPUT: u16 = 101;
const DCL_OUTPUT_SIV: u16 = 103;
const DCL_TEMPS: u16 = 104;
const DCL_GLOBAL_FLAGS: u16 = 106;
const DCL_THREAD_GROUP: u16 = 155;
const DCL_UAV_STRUCTURED: u16 = 158;
const DCL_RESOURCE_STRUCTURED: u16 = 162;

const KIND_TEMP: u8 = 0;
const KIND_INPUT: u8 = 1;
const KIND_OUTPUT: u8 = 2;
const KIND_IMM: u8 = 4;
const KIND_SAMPLER: u8 = 6;
const KIND_RESOURCE: u8 = 7;
const KIND_CB: u8 = 8;
const KIND_UAV: u8 = 30;
const KIND_TID: u8 = 32;
const KIND_TGID: u8 = 33;
const KIND_GTID: u8 = 34;
const KIND_GIX: u8 = 36;

const NZ: u32 = 1 << 18;
const SATURATE: u32 = 1 << 13;

#[derive(Clone, Debug)]
struct Place {
    kind: u8,
    index: u32,
    ty: Type,
    width: usize,
    swizzle: [u8; 4],
}

#[derive(Clone, Debug)]
struct CBField {
    buffer: usize,
    offset: u32,
    ty: Type,
    row_major: bool,
}

fn struct_decl<'a>(program: &'a Program, ty: &Type) -> Option<&'a StructDecl> {
    if let Type::Struct(name) = ty {
        program.structs.iter().find(|s| &s.name == name)
    } else {
        None
    }
}

fn component_type(ty: &Type) -> u32 {
    match ty.scalar_kind() {
        ScalarKind::Float => 3,
        ScalarKind::Int => 2,
        ScalarKind::UInt => 1,
        ScalarKind::Bool => 0,
    }
}

fn semantic_parts(semantic: &str) -> (String, u32) {
    let upper = semantic.to_ascii_uppercase();
    let digits = upper
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    let index = digits.parse::<u32>().unwrap_or(0);
    let base = upper[..upper.len() - digits.len()].to_owned();
    (base, index)
}

fn system_value(semantic: &str) -> u32 {
    let (base, _) = semantic_parts(semantic);
    match base.as_str() {
        "SV_POSITION" => 1,
        "SV_TARGET" => 64,
        "SV_DEPTH" => 13,
        "SV_DISPATCHTHREADID" => 19,
        "SV_GROUPID" => 20,
        "SV_GROUPTHREADID" => 21,
        "SV_GROUPINDEX" => 22,
        _ => 0,
    }
}

#[derive(Clone, Debug)]
struct SigEntry {
    semantic: String,
    index: u32,
    system: u32,
    component: u32,
    register: u32,
    mask: u8,
}

fn push_signature_entry(
    out: &mut Vec<SigEntry>,
    semantic: Option<&str>,
    ty: &Type,
    register: &mut u32,
) {
    let Some(semantic) = semantic else { return };
    let (_base, index) = semantic_parts(semantic);
    let upper = semantic.to_ascii_uppercase();
    let digits = upper
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .count();
    let width = ty.components().clamp(1, 4);
    out.push(SigEntry {
        semantic: semantic[..semantic.len() - digits].to_owned(),
        index,
        system: system_value(semantic),
        component: component_type(ty),
        register: *register,
        mask: ((1u8 << width) - 1) & 15,
    });
    *register += 1;
}

fn input_signature_entries(program: &Program) -> Vec<SigEntry> {
    let mut out = Vec::new();
    let mut register = 0;
    for param in &program.entry.params {
        if let Some(st) = struct_decl(program, &param.ty) {
            for field in &st.fields {
                push_signature_entry(
                    &mut out,
                    field.semantic.as_deref(),
                    &field.ty,
                    &mut register,
                );
            }
        } else {
            push_signature_entry(
                &mut out,
                param.semantic.as_deref(),
                &param.ty,
                &mut register,
            );
        }
    }
    out
}

fn output_signature_entries(program: &Program) -> Vec<SigEntry> {
    let mut out = Vec::new();
    let mut register = 0;
    if let Some(st) = struct_decl(program, &program.entry.return_type) {
        for field in &st.fields {
            push_signature_entry(
                &mut out,
                field.semantic.as_deref(),
                &field.ty,
                &mut register,
            );
        }
    } else {
        push_signature_entry(
            &mut out,
            program.entry.return_semantic.as_deref(),
            &program.entry.return_type,
            &mut register,
        );
    }
    out
}

fn input_key_place(program: &Program) -> Vec<(String, Type, u32)> {
    let mut out = Vec::new();
    let mut register = 0;
    for param in &program.entry.params {
        if let Some(st) = struct_decl(program, &param.ty) {
            for field in &st.fields {
                out.push((
                    format!("{}.{}", param.name, field.name),
                    field.ty.clone(),
                    register,
                ));
                register += 1;
            }
        } else {
            out.push((param.name.clone(), param.ty.clone(), register));
            register += 1;
        }
    }
    out
}

fn cb_field_expr<'a>(g: &Gen<'a>, expr: &Expr) -> Option<CBField> {
    match expr {
        Expr::Name(name) => g.cb_fields.get(name).cloned(),
        Expr::Member { object, name } if matches!(&**object, Expr::Name(base) if g.program.cbuffers.iter().any(|cb| &cb.name == base)) => {
            g.cb_fields.get(name).cloned()
        }
        _ => None,
    }
}

pub fn compile_program(program: &Program) -> Result<Vec<u8>, Vec<Diagnostic>> {
    let mut generator = Gen::new(program);
    generator.generate()?;
    let shex = generator.finish_shex(program);
    let rdef = rdef(program);
    let (isgn, osgn) = signatures(program);
    let stat = stat_chunk(generator.instruction_count, generator.temp_count);
    let chunks = [
        chunk(*b"RDEF", &rdef),
        chunk(*b"ISGN", &isgn),
        chunk(*b"OSGN", &osgn),
        chunk(*b"SHEX", &shex),
        chunk(*b"STAT", &stat),
    ];
    Container::build(&chunks).map_err(|e| vec![Diagnostic::new("<dxbc>", 1, 1, e.to_string())])
}

struct Gen<'a> {
    program: &'a Program,
    body: Vec<u32>,
    decls: Vec<u32>,
    errors: Vec<Diagnostic>,
    vars: BTreeMap<String, Place>,
    cb_fields: BTreeMap<String, CBField>,
    resources: BTreeMap<String, &'a Resource>,
    temp_count: u32,
    instruction_count: u32,
    used_thread_inputs: Vec<u8>,
    scope_depth: usize,
}

impl<'a> Gen<'a> {
    fn new(program: &'a Program) -> Self {
        let mut cb_fields = BTreeMap::new();
        for cb in &program.cbuffers {
            for var in &cb.variables {
                cb_fields.insert(
                    var.name.clone(),
                    CBField {
                        buffer: cb.register,
                        offset: var.offset,
                        ty: var.ty.clone(),
                        row_major: var.row_major,
                    },
                );
            }
        }
        let resources = program
            .resources
            .iter()
            .map(|r| (r.name.clone(), r))
            .collect();
        Self {
            program,
            body: Vec::new(),
            decls: Vec::new(),
            errors: Vec::new(),
            vars: BTreeMap::new(),
            cb_fields,
            resources,
            temp_count: 0,
            instruction_count: 0,
            used_thread_inputs: Vec::new(),
            scope_depth: 0,
        }
    }

    fn error(&mut self, message: impl Into<String>) {
        if self.errors.len() < 32 {
            self.errors
                .push(Diagnostic::new("<shader>", 1, 1, message.into()))
        }
    }
    fn temp(&mut self, ty: Type, width: usize) -> Place {
        let index = self.temp_count;
        self.temp_count += 1;
        if self.temp_count > 255 {
            self.error("temporary register limit exceeded")
        }
        Place {
            kind: KIND_TEMP,
            index,
            ty,
            width,
            swizzle: [0, 1, 2, 3],
        }
    }
    fn emit(&mut self, opcode: u16, controls: u32, operands: &[Vec<u32>], data: &[u32]) {
        let len = 1 + operands.iter().map(Vec::len).sum::<usize>() + data.len();
        if len > 127 {
            self.error("single SM5 instruction exceeds token limit");
            return;
        }
        self.body
            .push((len as u32) << 24 | u32::from(opcode) | controls);
        for operand in operands {
            self.body.extend_from_slice(operand)
        }
        self.body.extend_from_slice(data);
        self.instruction_count += 1;
    }
    fn emit_decl(&mut self, opcode: u16, controls: u32, operands: &[Vec<u32>], data: &[u32]) {
        let len = 1 + operands.iter().map(Vec::len).sum::<usize>() + data.len();
        self.decls
            .push((len as u32) << 24 | u32::from(opcode) | controls);
        for operand in operands {
            self.decls.extend_from_slice(operand)
        }
        self.decls.extend_from_slice(data);
    }

    fn generate(&mut self) -> Result<(), Vec<Diagnostic>> {
        self.emit_decl(DCL_GLOBAL_FLAGS, 0, &[], &[]);
        for cb in &self.program.cbuffers {
            let words = (cb.size_bytes / 16).max(1);
            self.emit_decl(
                DCL_CB,
                0,
                &[cb_decl_operand(cb.register as u32, words)],
                &[],
            );
        }
        for resource in &self.program.resources {
            match resource.kind {
                ResourceKind::Texture2D => self.emit_decl(
                    DCL_RESOURCE_TEXTURE2D,
                    0x1800,
                    &[resource_operand(KIND_RESOURCE, resource.register as u32)],
                    &[0x5555],
                ),
                ResourceKind::Sampler => self.emit_decl(
                    DCL_SAMPLER,
                    0,
                    &[resource_operand(KIND_SAMPLER, resource.register as u32)],
                    &[],
                ),
                ResourceKind::StructuredBuffer => self.emit_decl(
                    DCL_RESOURCE_STRUCTURED,
                    0,
                    &[resource_operand(KIND_RESOURCE, resource.register as u32)],
                    &[4],
                ),
                ResourceKind::RWStructuredBuffer => self.emit_decl(
                    DCL_UAV_STRUCTURED,
                    0,
                    &[resource_operand(KIND_UAV, resource.register as u32)],
                    &[4],
                ),
                ResourceKind::RWTexture2D => {
                    self.error("RWTexture2D emission is not yet supported by the bounded runtime")
                }
            }
        }
        for param in &self.program.entry.params {
            if let Some(kind) = system_kind(param.semantic.as_deref()) {
                self.used_thread_inputs.push(kind);
                self.vars.insert(
                    param.name.clone(),
                    Place {
                        kind,
                        index: 0,
                        ty: param.ty.clone(),
                        width: param.ty.components().min(4),
                        swizzle: [0, 1, 2, 3],
                    },
                );
            } else if self.program.target != Target::Compute5 {
                if let Some(st) = struct_decl(self.program, &param.ty) {
                    for field in &st.fields {
                        let key = format!("{}.{}", param.name, field.name);
                        let index = input_key_place(self.program)
                            .iter()
                            .find(|(name, _, _)| name == &key)
                            .map(|(_, _, register)| *register)
                            .unwrap_or(0);
                        let width = field.ty.components().min(4);
                        self.vars.insert(
                            key,
                            Place {
                                kind: KIND_INPUT,
                                index,
                                ty: field.ty.clone(),
                                width,
                                swizzle: [0, 1, 2, 3],
                            },
                        );
                    }
                } else {
                    let index = input_key_place(self.program)
                        .iter()
                        .find(|(name, _, _)| name == &param.name)
                        .map(|(_, _, register)| *register)
                        .unwrap_or(0);
                    let width = param.ty.components().min(4);
                    self.vars.insert(
                        param.name.clone(),
                        Place {
                            kind: KIND_INPUT,
                            index,
                            ty: param.ty.clone(),
                            width,
                            swizzle: [0, 1, 2, 3],
                        },
                    );
                }
            } else {
                self.error(format!(
                    "unsupported compute parameter `{}` without system-value semantic",
                    param.name
                ));
            }
        }
        if self.program.target != Target::Compute5 {
            let input_count = self.vars.values().filter(|p| p.kind == KIND_INPUT).count() as u32;
            for index in 0..input_count {
                let width = self
                    .vars
                    .values()
                    .find(|p| p.kind == KIND_INPUT && p.index == index)
                    .map(|p| ((1u8 << p.width.min(4)) - 1) & 15)
                    .unwrap_or(15);
                let op = if self.program.target == Target::Pixel5 {
                    DCL_INPUT_PS
                } else {
                    DCL_INPUT
                };
                let controls = if self.program.target == Target::Pixel5 {
                    0x1000
                } else {
                    0
                };
                self.emit_decl(op, controls, &[reg_operand(KIND_INPUT, index, width)], &[]);
            }
            if self.program.target == Target::Vertex5 {
                self.emit_decl(DCL_OUTPUT_SIV, 0, &[reg_operand(KIND_OUTPUT, 0, 15)], &[1]);
                self.emit_decl(DCL_OUTPUT, 0, &[reg_operand(KIND_OUTPUT, 1, 15)], &[]);
                let zero = Place {
                    kind: KIND_OUTPUT,
                    index: 1,
                    ty: Type::Float(4),
                    width: 4,
                    swizzle: [0, 1, 2, 3],
                };
                self.emit(OP_MOV, 0, &[dest(&zero, 4), imm4(vec![0, 0, 0, 0])], &[]);
            } else {
                self.emit_decl(DCL_OUTPUT, 0, &[reg_operand(KIND_OUTPUT, 0, 15)], &[]);
            }
        }
        let body = self.program.entry.body.clone();
        self.statements(&body);
        self.emit(OP_RET, 0, &[], &[]);
        if !self.errors.is_empty() {
            return Err(self.errors.clone());
        }

        for kind in self.used_thread_inputs.clone() {
            self.emit_decl(DCL_INPUT, 0, &[sys_operand(kind, 7)], &[]);
        }
        if self.program.target == Target::Compute5 {
            let group = self.program.entry.numthreads.unwrap_or([1, 1, 1]);
            self.emit_decl(DCL_THREAD_GROUP, 0, &[], &[group[0], group[1], group[2]]);
        }
        if self.temp_count != 0 {
            self.emit_decl(DCL_TEMPS, 0, &[], &[self.temp_count])
        }
        Ok(())
    }

    fn statements(&mut self, stmts: &[Stmt]) {
        self.scope_depth += 1;
        if self.scope_depth > 64 {
            self.error("statement nesting limit exceeded");
            return;
        }
        for stmt in stmts {
            self.statement(stmt)
        }
        self.scope_depth -= 1;
    }

    fn statement(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Block(body)
            | Stmt::If {
                then_body: body, ..
            } if false => self.statements(body),
            Stmt::Block(body) => self.statements(body),
            Stmt::Decl(decl) => {
                if decl.array.is_some() {
                    self.error("local arrays are not yet lowered");
                    return;
                }
                if let Some(st) = struct_decl(self.program, &decl.ty) {
                    for field in &st.fields {
                        let width = field.ty.components().min(4);
                        let place = self.temp(field.ty.clone(), width);
                        self.vars
                            .insert(format!("{}.{}", decl.name, field.name), place);
                    }
                    if decl.init.is_some() {
                        self.error("struct initializers are not yet lowered");
                    }
                    return;
                }
                let width = decl.ty.components().min(4);
                let place = self.temp(decl.ty.clone(), width);
                self.vars.insert(decl.name.clone(), place.clone());
                if let Some(init) = &decl.init {
                    let value = self.expr(init, width);
                    self.copy(&place, &value);
                }
            }
            Stmt::Expr(expr) => {
                self.expr(expr, 1);
            }
            Stmt::Return(value) => {
                // Graphics output lowering is intentionally simple and direct:
                // a returned value is copied to o0, and vertex o1 is zero-filled
                // when the program does not use a second varying.
                if let Some(value) = value {
                    if let Some(st) = struct_decl(self.program, &self.program.entry.return_type) {
                        let outputs = output_signature_entries(self.program);
                        if let Expr::Name(base) = value {
                            for field in &st.fields {
                                let Some(sig) = outputs.iter().find(|entry| {
                                    field.semantic.as_deref().is_some_and(|semantic| {
                                        let (base_name, index) = semantic_parts(semantic);
                                        base_name.eq_ignore_ascii_case(&entry.semantic)
                                            && index == entry.index
                                    })
                                }) else {
                                    continue;
                                };
                                let key = format!("{base}.{}", field.name);
                                if let Some(value) = self.vars.get(&key).cloned() {
                                    let output = Place {
                                        kind: KIND_OUTPUT,
                                        index: sig.register,
                                        ty: field.ty.clone(),
                                        width: field.ty.components().min(4),
                                        swizzle: [0, 1, 2, 3],
                                    };
                                    self.copy(&output, &value);
                                } else {
                                    self.error(format!(
                                        "return struct field `{}` was not assigned",
                                        field.name
                                    ));
                                }
                            }
                        } else {
                            self.error("struct return values must be local variables in the bounded lowering");
                        }
                    } else {
                        let width = self.infer_width(value).clamp(1, 4);
                        let value = self.expr(value, width);
                        let output = Place {
                            kind: KIND_OUTPUT,
                            index: 0,
                            ty: value.ty.clone(),
                            width,
                            swizzle: [0, 1, 2, 3],
                        };
                        self.copy(&output, &value);
                    }
                }
                // The final epilogue emits the single supported ret. Early
                // returns inside structured control flow remain outside the
                // bounded executable profile.
            }
            Stmt::Discard => {
                let one = self.literal_int(1, Type::Int(1));
                self.emit(OP_DISCARD, NZ, &[src(&one, 1)], &[]);
            }
            Stmt::If {
                cond,
                then_body,
                else_body,
            } => {
                let cond = self.expr(cond, 1);
                self.emit(OP_IF, NZ, &[src(&cond, 1)], &[]);
                self.statements(then_body);
                if !else_body.is_empty() {
                    self.emit(OP_ELSE, 0, &[], &[]);
                    self.statements(else_body);
                }
                self.emit(OP_ENDIF, 0, &[], &[]);
            }
            Stmt::While { cond, body } => {
                self.emit(OP_LOOP, 0, &[], &[]);
                let c = self.expr(cond, 1);
                self.emit(OP_BREAKC, 0, &[src(&c, 1)], &[]);
                self.statements(body);
                self.emit(OP_ENDLOOP, 0, &[], &[]);
            }
            Stmt::DoWhile { body, cond } => {
                self.emit(OP_LOOP, 0, &[], &[]);
                self.statements(body);
                let c = self.expr(cond, 1);
                self.emit(OP_BREAKC, 0, &[src(&c, 1)], &[]);
                self.emit(OP_ENDLOOP, 0, &[], &[]);
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(init) = init {
                    self.statement(init)
                }
                self.emit(OP_LOOP, 0, &[], &[]);
                if let Some(cond) = cond {
                    let c = self.expr(cond, 1);
                    self.emit(OP_BREAKC, 0, &[src(&c, 1)], &[]);
                }
                self.statements(body);
                if let Some(step) = step {
                    self.expr(step, 1);
                }
                self.emit(OP_ENDLOOP, 0, &[], &[]);
            }
            Stmt::Break => self.emit(OP_BREAK, 0, &[], &[]),
            Stmt::Continue => self.emit(OP_CONTINUE, 0, &[], &[]),
        }
    }

    fn infer_width(&self, expr: &Expr) -> usize {
        match expr {
            Expr::Bool(_) | Expr::Int(_) | Expr::UInt(_) | Expr::Float(_) => 1,
            Expr::Name(name) => self
                .vars
                .get(name)
                .map(|place| place.width)
                .or_else(|| {
                    self.cb_fields
                        .get(name)
                        .map(|field| field.ty.components().min(4))
                })
                .unwrap_or(1),
            Expr::Member { object, name } => {
                if is_swizzle(name) {
                    return name.len().min(4);
                }
                if let Expr::Name(base) = &**object {
                    let key = format!("{base}.{name}");
                    if let Some(place) = self.vars.get(&key) {
                        return place.width;
                    }
                }
                self.infer_width(object)
            }
            Expr::Unary { expr, .. } => self.infer_width(expr),
            Expr::Binary { left, right, .. } => {
                self.infer_width(left).max(self.infer_width(right)).min(4)
            }
            Expr::Ternary { yes, no, .. } => self.infer_width(yes).max(self.infer_width(no)).min(4),
            Expr::Assign { target, value, .. } => {
                self.infer_width(target).max(self.infer_width(value)).min(4)
            }
            Expr::Construct { ty, .. } | Expr::Cast { ty, .. } => ty.components().min(4),
            Expr::Call { name, args } => {
                if matches!(name.as_str(), "dot" | "length" | "distance") {
                    1
                } else {
                    args.iter()
                        .map(|arg| self.infer_width(arg))
                        .max()
                        .unwrap_or(1)
                        .min(4)
                }
            }
            Expr::Method { name, object, .. } => {
                if name == "Sample" {
                    4
                } else {
                    self.infer_width(object)
                }
            }
            Expr::Index { object, .. } => {
                if let Expr::Name(resource) = &**object {
                    self.resources
                        .get(resource)
                        .and_then(|resource| resource.ty.clone())
                        .map(|ty| ty.components().min(4))
                        .unwrap_or(1)
                } else {
                    1
                }
            }
        }
    }

    fn expr(&mut self, expr: &Expr, width: usize) -> Place {
        match expr {
            Expr::Bool(v) => self.literal_int(i64::from(*v), Type::Bool(1)),
            Expr::Int(v) => self.literal_int(*v, Type::Int(1)),
            Expr::UInt(v) => self.literal_int((*v).min(i64::MAX as u64) as i64, Type::UInt(1)),
            Expr::Float(v) => self.literal_float(*v),
            Expr::Name(name) => {
                if let Some(place) = self.vars.get(name) {
                    return place.clone();
                }
                if let Some(field) = self.cb_fields.get(name).cloned() {
                    return self.cb_place(&field, width);
                }
                if self.resources.contains_key(name) {
                    self.error(format!(
                        "resource `{name}` cannot be used as a numeric value"
                    ));
                } else {
                    self.error(format!("undeclared identifier `{name}`"))
                }
                self.temp(Type::Float(width as u8), width)
            }
            Expr::Member { object, name } => {
                // A plain cbuffer matrix/variable may be referenced through the
                // buffer name, while vector components use HLSL swizzles.
                if let Expr::Name(base) = &**object
                    && self.program.cbuffers.iter().any(|cb| &cb.name == base)
                    && let Some(field) = self.cb_fields.get(name).cloned()
                {
                    return self.cb_place(&field, width);
                }
                if let Expr::Name(base) = &**object {
                    let key = format!("{base}.{name}");
                    if let Some(place) = self.vars.get(&key) {
                        return place.clone();
                    }
                }
                let object_width = match &**object {
                    Expr::Name(n) => self
                        .vars
                        .get(n)
                        .map(|p| p.width)
                        .unwrap_or_else(|| self.infer_width(object)),
                    _ => self.infer_width(object),
                };
                let object = self.expr(object, object_width);
                if is_swizzle(name) {
                    let mut swizzle = [object.swizzle[0]; 4];
                    for (i, c) in name.bytes().take(4).enumerate() {
                        let component = swizzle_component(c).unwrap_or(0);
                        swizzle[i] = object.swizzle[usize::from(component).min(3)];
                    }
                    return Place {
                        width: name.len().min(4),
                        swizzle,
                        ..object
                    };
                }
                // Struct input field lookup is intentionally conservative in
                // this first lowering: same-named parameter fields are already
                // direct bindings, so unknown members are diagnostics.
                self.error(format!("unsupported member access `.{name}`"));
                object
            }
            Expr::Unary { op, expr } => {
                let a = self.expr(expr, width);
                match op.as_str() {
                    "-" if matches!(a.ty.scalar_kind(), ScalarKind::Float) => {
                        self.unary_float(0, &a, width, true)
                    }
                    "-" => self.alu1(OP_INEG, &a, width),
                    "~" => self.alu1(OP_NOT, &a, width),
                    "!" => {
                        let zero = self.literal_int(0, a.ty.clone());
                        self.binary(OP_IEQ, &a, &zero, width)
                    }
                    _ => {
                        self.error(format!("unsupported unary operator {op}"));
                        a
                    }
                }
            }
            Expr::Binary { op, left, right } => {
                let w = width
                    .max(self.infer_width(left))
                    .max(self.infer_width(right))
                    .min(4);
                let a = self.expr(left, w);
                let b = self.expr(right, w);
                self.binary_expr(op, &a, &b, w)
            }
            Expr::Ternary { cond, yes, no } => {
                let c = self.expr(cond, 1);
                let a = self.expr(yes, width);
                let b = self.expr(no, width);
                self.alu3(OP_MOVC, &c, &a, &b, width)
            }
            Expr::Assign { op, target, value } => self.assign(op, target, value),
            Expr::Construct { ty, args } => self.construct(ty, args),
            Expr::Cast { ty, expr } => {
                let a = self.expr(expr, width);
                self.convert(&a, ty, width)
            }
            Expr::Call { name, args } => self.call(name, args, width),
            Expr::Method { object, name, args } => self.method(object, name, args, width),
            Expr::Index { .. } => self.load_index(expr, width),
        }
    }

    fn literal_int(&mut self, value: i64, ty: Type) -> Place {
        let place = self.temp(ty, 1);
        self.emit(OP_MOV, 0, &[dest(&place, 1), imm1(value as u32)], &[]);
        place
    }
    fn literal_float(&mut self, value: f32) -> Place {
        let place = self.temp(Type::Float(1), 1);
        self.emit(OP_MOV, 0, &[dest(&place, 1), imm1(value.to_bits())], &[]);
        place
    }
    fn alu1(&mut self, op: u16, a: &Place, width: usize) -> Place {
        let d = self.temp(a.ty.clone(), width);
        self.emit(op, 0, &[dest(&d, width), src(a, width)], &[]);
        d
    }
    fn binary(&mut self, op: u16, a: &Place, b: &Place, width: usize) -> Place {
        let ty = arithmetic_type(&a.ty, &b.ty);
        let d = self.temp(ty, width);
        self.emit(op, 0, &[dest(&d, width), src(a, width), src(b, width)], &[]);
        d
    }
    fn alu3(&mut self, op: u16, a: &Place, b: &Place, c: &Place, width: usize) -> Place {
        let ty = arithmetic_type(&b.ty, &c.ty);
        let d = self.temp(ty, width);
        self.emit(
            op,
            0,
            &[dest(&d, width), src(a, width), src(b, width), src(c, width)],
            &[],
        );
        d
    }
    fn unary_float(&mut self, _op: u16, a: &Place, width: usize, negate: bool) -> Place {
        if negate {
            let zero = self.literal_float(0.0);
            {
                let scale = self.literal_float(-1.0);
                let neg = self.binary(OP_MUL, a, &scale, width);
                self.binary(OP_ADD, &zero, &neg, width)
            }
        } else {
            a.clone()
        }
    }

    fn binary_expr(&mut self, op: &str, a: &Place, b: &Place, width: usize) -> Place {
        let floaty = matches!(a.ty.scalar_kind(), ScalarKind::Float)
            || matches!(b.ty.scalar_kind(), ScalarKind::Float);
        let unsigned = matches!(a.ty.scalar_kind(), ScalarKind::UInt)
            && matches!(b.ty.scalar_kind(), ScalarKind::UInt);
        let aa;
        let bb;
        let (a, b) = if floaty {
            aa = if matches!(a.ty.scalar_kind(), ScalarKind::Float) {
                a.clone()
            } else {
                self.convert(a, &Type::Float(width as u8), width)
            };
            bb = if matches!(b.ty.scalar_kind(), ScalarKind::Float) {
                b.clone()
            } else {
                self.convert(b, &Type::Float(width as u8), width)
            };
            (&aa, &bb)
        } else {
            (a, b)
        };
        let bool_result = |g: &mut Self, op| {
            let ty = Type::UInt(width as u8);
            let aa = Place {
                ty: ty.clone(),
                ..a.clone()
            };
            let bb = Place { ty, ..b.clone() };
            g.binary(op, &aa, &bb, width)
        };
        match op {
            "+" => self.binary(if floaty { OP_ADD } else { OP_IADD }, a, b, width),
            "-" => {
                if floaty {
                    let neg_one = self.literal_float(-1.0);
                    self.alu3(OP_MAD, b, &neg_one, a, width)
                } else {
                    let neg_one = self.literal_int(-1, Type::Int(1));
                    self.alu3(OP_IMAD, b, &neg_one, a, width)
                }
            }
            "*" if floaty => self.binary(OP_MUL, a, b, width),
            "*" => {
                let zero = self.literal_int(0, Type::Int(1));
                self.alu3(OP_IMAD, a, b, &zero, width)
            }
            "/" if floaty => self.binary(OP_DIV, a, b, width),
            "/" => {
                self.error("integer division is not supported by the bounded SM5 runtime");
                a.clone()
            }
            "%" => {
                self.error("integer remainder is not supported by the bounded SM5 runtime");
                a.clone()
            }
            "<<" => self.binary(OP_ISHL, a, b, width),
            ">>" if unsigned => self.binary(OP_USHR, a, b, width),
            ">>" => self.binary(OP_ISHR, a, b, width),
            "&" => self.binary(OP_AND, a, b, width),
            "|" => self.binary(OP_OR, a, b, width),
            "^" => self.binary(OP_XOR, a, b, width),
            "==" => bool_result(self, OP_IEQ),
            "!=" => bool_result(self, OP_INE),
            "<" if floaty => bool_result(self, OP_FLT),
            "<" if unsigned => bool_result(self, OP_ULT),
            "<" => bool_result(self, OP_ILT),
            ">=" if floaty => {
                let x = bool_result(self, OP_FLT);
                let zero = self.literal_int(0, Type::Int(1));
                self.binary(OP_INE, &x, &zero, width)
            }
            ">=" if unsigned => bool_result(self, OP_UGE),
            ">=" => bool_result(self, OP_IGE),
            ">" => self.binary_expr("<", b, a, width),
            "<=" => {
                let gt = self.binary_expr(">", a, b, width);
                let zero = self.literal_int(0, Type::Int(1));
                self.binary(OP_IEQ, &gt, &zero, width)
            }
            "&&" => self.binary(OP_AND, a, b, width),
            "||" => self.binary(OP_OR, a, b, width),
            _ => {
                self.error(format!("unsupported binary operator {op}"));
                a.clone()
            }
        }
    }

    fn construct(&mut self, ty: &Type, args: &[Expr]) -> Place {
        let width = ty.components().min(4);
        let place = self.temp(ty.clone(), width);
        if width == 4
            && args.len() == 4
            && args
                .iter()
                .all(|a| matches!(a, Expr::Float(_) | Expr::Int(_) | Expr::UInt(_)))
        {
            let values: Vec<u32> = args
                .iter()
                .map(|a| match a {
                    Expr::Float(v) => v.to_bits(),
                    Expr::Int(v) => *v as u32,
                    Expr::UInt(v) => *v as u32,
                    _ => 0,
                })
                .collect();
            self.emit(OP_MOV, 0, &[dest(&place, 4), imm4(values)], &[]);
            return place;
        }
        let mut lane = 0usize;
        for arg in args {
            if lane >= width {
                break;
            }
            let inferred = match arg {
                Expr::Name(n) => self
                    .vars
                    .get(n)
                    .map(|p| p.width)
                    .unwrap_or_else(|| self.infer_width(arg)),
                Expr::Member { object, name } if is_swizzle(name) => name.len().min(4),
                _ => self.infer_width(arg),
            };
            let value = self.expr(arg, inferred.min(width - lane));
            for part in 0..value.width.min(width - lane) {
                if lane + part < width {
                    self.emit(
                        OP_MOV,
                        0,
                        &[
                            dest_lane(&place, (lane + part) as u8),
                            src_lane(&value, part as u8),
                        ],
                        &[],
                    );
                }
            }
            lane += value.width.max(1);
        }
        if lane == 1 && width > 1 {
            let first = place.clone();
            for component in 1..width {
                self.emit(
                    OP_MOV,
                    0,
                    &[dest_lane(&place, component as u8), src_lane(&first, 0)],
                    &[],
                )
            }
        }
        place
    }

    fn convert(&mut self, a: &Place, ty: &Type, width: usize) -> Place {
        let op = match (a.ty.scalar_kind(), ty.scalar_kind()) {
            (ScalarKind::Float, ScalarKind::Int) => OP_FTOI,
            (ScalarKind::Float, ScalarKind::UInt) => OP_FTOU,
            (ScalarKind::Int, ScalarKind::Float) => OP_ITOF,
            (ScalarKind::UInt, ScalarKind::Float) => OP_UTOF,
            _ => OP_MOV,
        };
        let mut d = self.temp(ty.clone(), width);
        d.width = width;
        self.emit(op, 0, &[dest(&d, width), src(a, width)], &[]);
        d
    }

    fn call(&mut self, name: &str, args: &[Expr], width: usize) -> Place {
        let vals: Vec<Place> = args
            .iter()
            .map(|a| {
                let w = self.infer_width(a);
                self.expr(a, w)
            })
            .collect();
        let get = |i: usize, fallback: &Place| vals.get(i).unwrap_or(fallback).clone();
        if name == "mul"
            && args.len() == 2
            && let Some(field) = cb_field_expr(self, &args[1])
            && matches!(field.ty, Type::Matrix { rows: 4, cols: 4 })
        {
            let vector = self.expr(&args[0], 4);
            let result = self.temp(Type::Float(4), 4);
            let bank = field.buffer as u32;
            let base_vector = field.offset / 16;
            for lane in 0..4u8 {
                let matrix_operand = if field.row_major {
                    let column = self.temp(Type::Float(4), 4);
                    for row in 0..4u8 {
                        let component = ((field.offset % 16) / 4) as u8 + lane;
                        self.emit(
                            OP_MOV,
                            0,
                            &[
                                dest_lane(&column, row),
                                cb_source_operand(
                                    bank,
                                    base_vector + u32::from(row),
                                    1,
                                    [component.min(3); 4],
                                ),
                            ],
                            &[],
                        );
                    }
                    src(&column, 4)
                } else {
                    cb_source_operand(bank, base_vector + u32::from(lane), 4, [0, 1, 2, 3])
                };
                self.emit(
                    OP_DP4,
                    0,
                    &[dest_lane(&result, lane), src(&vector, 4), matrix_operand],
                    &[],
                );
            }
            return result;
        }
        match name {
            "mul" if vals.len() == 2 => {
                self.binary(OP_MUL, &vals[0], &vals[1], width.max(vals[0].width).min(4))
            }
            "dot" if vals.len() == 2 => {
                let w = vals[0].width.max(vals[1].width).min(4);
                let op = match w {
                    2 => OP_DP2,
                    3 => OP_DP3,
                    _ => OP_DP4,
                };
                let d = self.temp(Type::Float(1), 1);
                self.emit(
                    op,
                    0,
                    &[dest(&d, 1), src(&vals[0], w), src(&vals[1], w)],
                    &[],
                );
                d
            }
            "saturate" if vals.len() == 1 => {
                let d = self.temp(vals[0].ty.clone(), vals[0].width);
                self.emit(
                    OP_MOV,
                    SATURATE,
                    &[dest(&d, vals[0].width), src(&vals[0], vals[0].width)],
                    &[],
                );
                d
            }
            "min" if vals.len() == 2 => self.binary(
                if vals[0].ty.scalar_kind() == ScalarKind::Float {
                    OP_MIN
                } else {
                    OP_IMIN
                },
                &vals[0],
                &vals[1],
                width,
            ),
            "max" if vals.len() == 2 => self.binary(
                if vals[0].ty.scalar_kind() == ScalarKind::Float {
                    OP_MAX
                } else {
                    OP_IMAX
                },
                &vals[0],
                &vals[1],
                width,
            ),
            "abs" if vals.len() == 1 => self.alu1(OP_ABS, &vals[0], width),
            "sqrt" if vals.len() == 1 => self.alu1(OP_SQRT, &vals[0], width),
            "rsqrt" if vals.len() == 1 => self.alu1(OP_RSQ, &vals[0], width),
            "floor" if vals.len() == 1 => self.alu1(OP_ROUND_NI, &vals[0], width),
            "ceil" if vals.len() == 1 => self.alu1(OP_ROUND_PI, &vals[0], width),
            "round" if vals.len() == 1 => self.alu1(OP_ROUND_NE, &vals[0], width),
            "trunc" if vals.len() == 1 => self.alu1(OP_ROUND_Z, &vals[0], width),
            "frac" if vals.len() == 1 => self.alu1(26, &vals[0], width),
            "asfloat" | "asuint" | "asint" if vals.len() == 1 => {
                let ty = match name {
                    "asfloat" => Type::Float(vals[0].width as u8),
                    "asuint" => Type::UInt(vals[0].width as u8),
                    _ => Type::Int(vals[0].width as u8),
                };
                let mut v = vals[0].clone();
                v.ty = ty;
                v
            }
            "clamp" if vals.len() == 3 => {
                let hiop = if vals[0].ty.scalar_kind() == ScalarKind::Float {
                    OP_MIN
                } else {
                    OP_IMIN
                };
                let loop_ = self.binary(hiop, &vals[0], &vals[2], width);
                let loopop = if vals[0].ty.scalar_kind() == ScalarKind::Float {
                    OP_MAX
                } else {
                    OP_IMAX
                };
                self.binary(loopop, &loop_, &vals[1], width)
            }
            "lerp" if vals.len() == 3 => {
                let delta = self.binary_expr("-", &vals[1], &vals[0], width);
                let scaled = self.binary(OP_MUL, &delta, &vals[2], width);
                self.binary(OP_ADD, &vals[0], &scaled, width)
            }
            "step" if vals.len() == 2 => {
                // step(edge,x): x >= edge as a 0/1 float mask.
                let ge = self.binary_expr(">=", &vals[1], &vals[0], width);
                self.convert(&ge, &Type::Float(width as u8), width)
            }
            "length" if vals.len() == 1 => {
                let w = vals[0].width.min(4);
                let sq = self.call("dot", &[args[0].clone(), args[0].clone()], 1);
                let _ = w;
                self.alu1(OP_SQRT, &sq, 1)
            }
            "normalize" if vals.len() == 1 => {
                let len = self.call("length", &[args[0].clone()], 1);
                let sq = self.binary(OP_MUL, &len, &len, 1);
                let scale = self.alu1(OP_RSQ, &sq, 1);
                self.binary(OP_MUL, &vals[0], &scale, vals[0].width)
            }
            "GroupMemoryBarrierWithGroupSync" | "AllMemoryBarrierWithGroupSync" => {
                self.emit(OP_SYNC, 0x1800, &[], &[]);
                self.literal_int(0, Type::Int(1))
            }
            _ => {
                self.error(format!(
                    "unsupported HLSL intrinsic or user function `{name}`"
                ));
                get(0, &self.literal_int(0, Type::Int(1)))
            }
        }
    }

    fn method(&mut self, object: &Expr, name: &str, args: &[Expr], width: usize) -> Place {
        if let Expr::Name(resource) = object
            && let Some(res) = self.resources.get(resource).copied()
        {
            match (res.kind, name) {
                (ResourceKind::Texture2D, "Sample") if args.len() == 2 => {
                    let uv = self.expr(&args[1], 2);
                    let sampler = self.literal_int(0, Type::Int(1));
                    let _ = sampler;
                    let d = self.temp(Type::Float(4), 4);
                    self.emit(
                        OP_SAMPLE,
                        0,
                        &[
                            dest(&d, 4),
                            src(&uv, 2),
                            resource_src(KIND_RESOURCE, res.register as u32),
                            resource_src(KIND_SAMPLER, sampler_register(self.program)),
                        ],
                        &[],
                    );
                    return d;
                }
                _ => self.error(format!("unsupported resource method `{name}`")),
            }
        }
        self.error(format!("unsupported method call `.{name}`"));
        self.expr(object, width)
    }

    fn load_index(&mut self, expr: &Expr, width: usize) -> Place {
        let Expr::Index { object, index } = expr else {
            return self.literal_int(0, Type::Int(1));
        };
        if let Expr::Name(name) = &**object
            && let Some(field) = self.cb_fields.get(name).cloned()
            && let Type::Array(element, count) = &field.ty
        {
            let literal = match index.as_ref() {
                Expr::Int(value) if *value >= 0 => Some(*value as u64),
                Expr::UInt(value) => Some(*value),
                _ => None,
            };
            let Some(element_index) = literal else {
                self.error(
                    "constant-buffer arrays require a literal index in the bounded lowering",
                );
                return self.literal_int(0, Type::Int(1));
            };
            if element_index as usize >= *count {
                self.error("constant-buffer array index is out of range");
                return self.literal_int(0, Type::Int(1));
            }
            let (element_size, _) = crate::sema::type_size_align_layout(element, field.row_major);
            let stride = element_size.max(1).div_ceil(16) * 16;
            let element_field = CBField {
                buffer: field.buffer,
                offset: field.offset + stride * element_index as u32,
                ty: (**element).clone(),
                row_major: field.row_major,
            };
            return self.cb_place(&element_field, width);
        }
        if let Expr::Name(resource) = &**object
            && let Some(res) = self.resources.get(resource).copied()
            && matches!(
                res.kind,
                ResourceKind::StructuredBuffer | ResourceKind::RWStructuredBuffer
            )
        {
            let idx = self.expr(index, 1);
            let d = self.temp(res.ty.clone().unwrap_or(Type::UInt(1)), width);
            let kind = if res.kind == ResourceKind::StructuredBuffer {
                KIND_RESOURCE
            } else {
                KIND_UAV
            };
            self.emit(
                OP_LD_STRUCTURED,
                0,
                &[
                    dest(&d, width),
                    src(&idx, 1),
                    imm1(0),
                    resource_src(kind, res.register as u32),
                ],
                &[],
            );
            return d;
        }
        self.error("only structured-buffer element loads are lowered");
        self.literal_int(0, Type::Int(1))
    }

    fn assign(&mut self, op: &str, target: &Expr, value: &Expr) -> Place {
        if matches!(target, Expr::Index { .. }) {
            return self.store_index(op, target, value);
        }
        let width = self.infer_width(value).max(self.infer_width(target)).min(4);
        let mut rhs = self.expr(value, width);
        if op != "=" {
            let current = self.expr(target, width);
            let base = match op {
                "+=" => "+",
                "-=" => "-",
                "*=" => "*",
                "/=" => "/",
                "++post" | "--post" => "+",
                _ => "=",
            };
            let delta = if op == "--post" {
                self.literal_int(-1, Type::Int(1))
            } else {
                rhs.clone()
            };
            rhs = self.binary_expr(base, &current, &delta, width);
        }
        if let Some(place) = self.place_for(target) {
            self.copy(&place, &rhs);
            return place;
        }
        self.error("assignment target is not assignable");
        rhs
    }

    fn store_index(&mut self, op: &str, target: &Expr, value: &Expr) -> Place {
        let Expr::Index { object, index } = target else {
            return self.literal_int(0, Type::Int(1));
        };
        let width = self.infer_width(value).clamp(1, 4);
        let mut rhs = self.expr(value, width);
        if op != "=" {
            let current = self.load_index(target, width);
            let base = match op {
                "+=" => "+",
                "-=" => "-",
                "*=" => "*",
                "/=" => "/",
                _ => "=",
            };
            rhs = self.binary_expr(base, &current, &rhs, width);
        }
        if let Expr::Name(resource) = &**object
            && let Some(res) = self.resources.get(resource).copied()
            && res.kind == ResourceKind::RWStructuredBuffer
        {
            let idx = self.expr(index, 1);
            self.emit(
                OP_STORE_STRUCTURED,
                0,
                &[
                    resource_dest(KIND_UAV, res.register as u32),
                    src(&idx, 1),
                    imm1(0),
                    src(&rhs, 1),
                ],
                &[],
            );
            return rhs;
        }
        self.error("only RWStructuredBuffer element stores are lowered");
        rhs
    }

    fn place_for(&mut self, expr: &Expr) -> Option<Place> {
        match expr {
            Expr::Name(name) => self.vars.get(name).cloned(),
            Expr::Member { object, name } => {
                if let Expr::Name(base) = &**object {
                    let key = format!("{base}.{name}");
                    if let Some(place) = self.vars.get(&key) {
                        return Some(place.clone());
                    }
                }
                if !is_swizzle(name) {
                    return None;
                }
                let object = self.expr(object, self.infer_width(object));
                let mut swizzle = [object.swizzle[0]; 4];
                for (i, c) in name.bytes().take(4).enumerate() {
                    let component = swizzle_component(c)?;
                    swizzle[i] = object.swizzle[usize::from(component).min(3)]
                }
                Some(Place {
                    width: name.len().min(4),
                    swizzle,
                    ..object
                })
            }
            _ => None,
        }
    }

    fn copy(&mut self, target: &Place, value: &Place) {
        if target.width == value.width
            && is_identity_swizzle(target)
            && is_identity_swizzle(value)
            && target.width > 1
        {
            self.emit(
                OP_MOV,
                0,
                &[dest(target, target.width), src(value, target.width)],
                &[],
            );
            return;
        }
        let lanes = target.width.min(value.width.max(1)).min(4);
        for lane in 0..lanes {
            self.emit(
                OP_MOV,
                0,
                &[
                    dest_lane(target, target.swizzle[lane]),
                    src_lane(value, lane as u8),
                ],
                &[],
            );
        }
    }

    fn cb_place(&mut self, field: &CBField, width: usize) -> Place {
        // Constants live in cbN[vector]. A scalar/vector uses its vector and
        // a component swizzle derived from the exact packed byte offset.
        let _row_major_layout = field.row_major;
        let vector = field.offset / 16;
        let component = ((field.offset % 16) / 4) as u8;
        let mut swizzle = [component; 4];
        for (i, item) in swizzle.iter_mut().enumerate().skip(1) {
            *item = (component + i as u8).min(3)
        }
        Place {
            kind: KIND_CB,
            index: (field.buffer as u32) << 16 | vector,
            ty: field.ty.clone(),
            width: width.min(field.ty.components()).max(1),
            swizzle,
        }
    }

    fn finish_shex(&self, program: &Program) -> Vec<u8> {
        let stage = match program.target {
            Target::Pixel5 => 0,
            Target::Vertex5 => 1,
            Target::Compute5 => 5,
        };
        let mut words = vec![((stage as u32) << 16) | (5 << 4), 0];
        words.extend_from_slice(&self.decls);
        words.extend_from_slice(&self.body);
        words[1] = words.len() as u32;
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }
}

fn sampler_register(program: &Program) -> u32 {
    program
        .resources
        .iter()
        .find(|r| r.kind == ResourceKind::Sampler)
        .map(|r| r.register as u32)
        .unwrap_or(0)
}
fn arithmetic_type(a: &Type, b: &Type) -> Type {
    if matches!(a.scalar_kind(), ScalarKind::Float) || matches!(b.scalar_kind(), ScalarKind::Float)
    {
        Type::Float(4)
    } else if matches!(a.scalar_kind(), ScalarKind::UInt)
        && matches!(b.scalar_kind(), ScalarKind::UInt)
    {
        Type::UInt(4)
    } else {
        Type::Int(4)
    }
}
fn is_swizzle(s: &str) -> bool {
    !s.is_empty() && s.len() <= 4 && s.bytes().all(|c| swizzle_component(c).is_some())
}
fn swizzle_component(c: u8) -> Option<u8> {
    match c {
        b'x' | b'r' => Some(0),
        b'y' | b'g' => Some(1),
        b'z' | b'b' => Some(2),
        b'w' | b'a' => Some(3),
        _ => None,
    }
}
fn is_identity_swizzle(p: &Place) -> bool {
    p.swizzle == [0, 1, 2, 3]
}
fn system_kind(semantic: Option<&str>) -> Option<u8> {
    match semantic?.to_ascii_uppercase().as_str() {
        "SV_DISPATCHTHREADID" => Some(KIND_TID),
        "SV_GROUPID" => Some(KIND_TGID),
        "SV_GROUPTHREADID" => Some(KIND_GTID),
        "SV_GROUPINDEX" => Some(KIND_GIX),
        _ => None,
    }
}

fn mask_token(kind: u8, mask: u8, dimension: u8) -> u32 {
    2 | u32::from(mask) << 4 | u32::from(kind) << 12 | u32::from(dimension) << 20
}
fn swizzle_token(kind: u8, swizzle: [u8; 4], dimension: u8) -> u32 {
    2 | 1 << 2
        | u32::from(swizzle[0]) << 4
        | u32::from(swizzle[1]) << 6
        | u32::from(swizzle[2]) << 8
        | u32::from(swizzle[3]) << 10
        | u32::from(kind) << 12
        | u32::from(dimension) << 20
}
fn select_token(kind: u8, component: u8, dimension: u8) -> u32 {
    2 | 2 << 2 | u32::from(component) << 4 | u32::from(kind) << 12 | u32::from(dimension) << 20
}

fn reg_operand(kind: u8, index: u32, mask: u8) -> Vec<u32> {
    vec![mask_token(kind, mask, 1), index]
}
fn sys_operand(kind: u8, mask: u8) -> Vec<u32> {
    vec![mask_token(kind, mask, 0)]
}
fn resource_operand(kind: u8, index: u32) -> Vec<u32> {
    reg_operand(kind, index, 15)
}
fn resource_dest(kind: u8, index: u32) -> Vec<u32> {
    reg_operand(kind, index, 1)
}
fn resource_src(kind: u8, index: u32) -> Vec<u32> {
    resource_operand(kind, index)
}
fn cb_decl_operand(bank: u32, vectors: u32) -> Vec<u32> {
    vec![swizzle_token(KIND_CB, [0, 1, 2, 3], 2), bank, vectors]
}
fn cb_source_operand(bank: u32, vector: u32, width: usize, swizzle: [u8; 4]) -> Vec<u32> {
    if width == 1 {
        vec![select_token(KIND_CB, swizzle[0], 2), bank, vector]
    } else {
        vec![swizzle_token(KIND_CB, swizzle, 2), bank, vector]
    }
}
fn imm1(value: u32) -> Vec<u32> {
    vec![1 | u32::from(KIND_IMM) << 12, value]
}
fn imm4(values: Vec<u32>) -> Vec<u32> {
    let mut v = vec![2 | u32::from(15u8) << 4 | u32::from(KIND_IMM) << 12];
    v.extend(values);
    v
}

fn src(place: &Place, width: usize) -> Vec<u32> {
    let width = width.clamp(1, 4);
    if place.kind == KIND_CB {
        return cb_source_operand(
            place.index >> 16,
            place.index & 0xffff,
            width,
            swizzle_for(place, width),
        );
    }
    if place.indicesless() {
        return vec![swizzle_token(place.kind, swizzle_for(place, width), 0)];
    }
    if width == 1 {
        return vec![select_token(place.kind, place.swizzle[0], 1), place.index];
    }
    vec![
        swizzle_token(place.kind, swizzle_for(place, width), 1),
        place.index,
    ]
}
fn dest(place: &Place, width: usize) -> Vec<u32> {
    if place.kind == KIND_OUTPUT || place.kind == KIND_TEMP || place.kind == KIND_INPUT {
        return reg_operand(
            place.kind,
            place.index,
            ((1u8 << width.clamp(1, 4)) - 1) & 15,
        );
    }
    reg_operand(
        place.kind,
        place.index,
        ((1u8 << width.clamp(1, 4)) - 1) & 15,
    )
}
fn dest_lane(place: &Place, lane: u8) -> Vec<u32> {
    reg_operand(place.kind, place.index, 1u8 << lane)
}
fn src_lane(place: &Place, lane: u8) -> Vec<u32> {
    if place.kind == KIND_CB {
        return cb_source_operand(
            place.index >> 16,
            place.index & 0xffff,
            1,
            [place.swizzle[usize::from(lane).min(3)]; 4],
        );
    }
    if place.indicesless() {
        return vec![select_token(
            place.kind,
            place.swizzle[usize::from(lane).min(3)],
            0,
        )];
    }
    vec![
        select_token(place.kind, place.swizzle[usize::from(lane).min(3)], 1),
        place.index,
    ]
}
fn swizzle_for(place: &Place, width: usize) -> [u8; 4] {
    let mut out = [place.swizzle[0]; 4];
    let copied = width.min(place.width).min(4);
    out[..copied].copy_from_slice(&place.swizzle[..copied]);
    out
}

impl Place {
    fn indicesless(&self) -> bool {
        matches!(self.kind, KIND_TID | KIND_TGID | KIND_GTID | KIND_GIX)
    }
}

fn rdef(program: &Program) -> Vec<u8> {
    let cb_count = program.cbuffers.len() as u32;
    let resource_count = program.resources.len() as u32;
    let cb_offset = 32usize;
    let resource_offset = cb_offset + program.cbuffers.len() * 24;
    let mut data = vec![0; resource_offset + program.resources.len() * 32];
    data[0..4].copy_from_slice(&cb_count.to_le_bytes());
    data[4..8].copy_from_slice(&(cb_offset as u32).to_le_bytes());
    data[8..12].copy_from_slice(&resource_count.to_le_bytes());
    data[12..16].copy_from_slice(&(resource_offset as u32).to_le_bytes());
    data[16..20].copy_from_slice(&0x00000500u32.to_le_bytes());
    data[28..32].copy_from_slice(&0x31314452u32.to_le_bytes());
    let creator = data.len() as u32;
    data[24..28].copy_from_slice(&creator.to_le_bytes());
    cstring(&mut data, "XenoraHLSL");

    for (cbi, cb) in program.cbuffers.iter().enumerate() {
        let cb_record = cb_offset + cbi * 24;
        let cb_name_pos = data.len() as u32;
        cstring(&mut data, &cb.name);
        let var_start = data.len() as u32;
        let var_count = cb.variables.len();
        let record_positions: Vec<usize> = (0..var_count).map(|i| data.len() + i * 40).collect();
        for v in &cb.variables {
            push_u32(&mut data, 0);
            push_u32(&mut data, v.offset);
            push_u32(&mut data, v.size);
            push_u32(&mut data, 2);
            push_u32(&mut data, 0);
            for _ in 0..5 {
                push_u32(&mut data, 0)
            }
        }
        let type_offsets: Vec<u32> = (0..var_count)
            .map(|i| data.len() as u32 + i as u32 * 36)
            .collect();
        for v in &cb.variables {
            let (class, kind, rows, cols, elements, members) = type_desc(&v.ty);
            for x in [class, kind, rows, cols, elements, members] {
                data.extend_from_slice(&x.to_le_bytes())
            }
            for _ in 0..5 {
                push_u32(&mut data, 0)
            }
            push_u32(&mut data, 0);
        }
        for (i, v) in cb.variables.iter().enumerate() {
            let name_pos = data.len() as u32;
            cstring(&mut data, &v.name);
            let record = record_positions[i];
            data[record..record + 4].copy_from_slice(&name_pos.to_le_bytes());
            data[record + 16..record + 20].copy_from_slice(&type_offsets[i].to_le_bytes());
        }
        data[cb_record..cb_record + 4].copy_from_slice(&cb_name_pos.to_le_bytes());
        data[cb_record + 4..cb_record + 8].copy_from_slice(&(var_count as u32).to_le_bytes());
        data[cb_record + 8..cb_record + 12].copy_from_slice(&var_start.to_le_bytes());
        data[cb_record + 12..cb_record + 16].copy_from_slice(&cb.size_bytes.to_le_bytes());
        data[cb_record + 16..cb_record + 20].copy_from_slice(&0u32.to_le_bytes());
        data[cb_record + 20..cb_record + 24].copy_from_slice(&0u32.to_le_bytes());
    }
    for (i, r) in program.resources.iter().enumerate() {
        let o = resource_offset + i * 32;
        let name_pos = data.len() as u32;
        cstring(&mut data, &r.name);
        let (kind, ret, dim) = match r.kind {
            ResourceKind::Texture2D => (2, 5, 4),
            ResourceKind::Sampler => (3, 0, 0),
            ResourceKind::StructuredBuffer => (5, 0, 0),
            ResourceKind::RWStructuredBuffer => (8, 0, 0),
            ResourceKind::RWTexture2D => (9, 5, 4),
        };
        for (off, val) in [
            (0, name_pos),
            (4, kind),
            (8, ret),
            (12, dim),
            (16, 0),
            (20, r.register as u32),
            (24, 1),
            (28, 0),
        ] {
            data[o + off..o + off + 4].copy_from_slice(&val.to_le_bytes())
        }
    }
    data
}
fn type_desc(ty: &Type) -> (u16, u16, u16, u16, u16, u16) {
    match ty {
        Type::Float(n) => (1, 3, 1, *n as u16, 0, 0),
        Type::Int(n) => (1, 2, 1, *n as u16, 0, 0),
        Type::UInt(n) => (1, 19, 1, *n as u16, 0, 0),
        Type::Bool(n) => (1, 1, 1, *n as u16, 0, 0),
        Type::Matrix { rows, cols } => (2, 3, *rows as u16, *cols as u16, 0, 0),
        Type::Array(element, count) => {
            let (_, kind, rows, cols, _, members) = type_desc(element);
            (
                4,
                kind,
                rows,
                cols,
                (*count).min(u16::MAX as usize) as u16,
                members,
            )
        }
        _ => (0, 0, 1, 1, 0, 0),
    }
}
fn signatures(program: &Program) -> (Vec<u8>, Vec<u8>) {
    if program.target == Target::Compute5 {
        return (signature_chunk(&[], true), signature_chunk(&[], false));
    }
    (
        signature_chunk(&input_signature_entries(program), true),
        signature_chunk(&output_signature_entries(program), false),
    )
}

fn signature_chunk(entries: &[SigEntry], input: bool) -> Vec<u8> {
    let count = entries.len() as u32;
    let start = 8u32;
    let mut data = Vec::new();
    push_u32(&mut data, count);
    push_u32(&mut data, start);
    let entries_start = data.len();
    data.resize(entries_start + entries.len() * 24, 0);
    for (i, entry) in entries.iter().enumerate() {
        let name_pos = data.len() as u32;
        cstring(&mut data, &entry.semantic);
        let record = entries_start + i * 24;
        let masks = u32::from(entry.mask) | if input { u32::from(entry.mask) << 8 } else { 0 };
        for (offset, value) in [
            (0, name_pos),
            (4, entry.index),
            (8, entry.system),
            (12, entry.component),
            (16, entry.register),
            (20, masks),
        ] {
            data[record + offset..record + offset + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    data
}
fn stat_chunk(instructions: u32, temps: u32) -> Vec<u8> {
    let mut v = vec![];
    for x in [
        instructions,
        temps,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ] {
        push_u32(&mut v, x)
    }
    v
}
