// SPDX-License-Identifier: GPL-3.0-or-later
//! Semantic validation and constant-buffer layout.
use crate::ast::*;
use crate::{Diagnostic, Target};

#[derive(Debug, Clone)]
pub struct Program {
    pub module: Module,
    pub entry: Function,
    pub target: Target,
    pub cbuffers: Vec<CBLayout>,
    pub resources: Vec<Resource>,
    pub structs: Vec<StructDecl>,
}

#[derive(Debug, Clone)]
pub struct CBLayout {
    pub name: String,
    pub register: usize,
    pub size_bytes: u32,
    pub variables: Vec<CBVariable>,
}

#[derive(Debug, Clone)]
pub struct CBVariable {
    pub name: String,
    pub ty: Type,
    pub offset: u32,
    pub size: u32,
    pub row_major: bool,
}

pub fn analyze(
    module: &Module,
    entry_name: &str,
    target: Target,
) -> Result<Program, Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut structs = Vec::new();
    let mut cbuffers = Vec::new();
    let mut resources = Vec::new();
    let mut entry: Option<Function> = None;
    for item in &module.items {
        match item {
            Item::Struct(s) => structs.push(s.clone()),
            Item::Resource(r) => resources.push(r.clone()),
            Item::CBuffer(cb) => cbuffers.push(layout_cbuffer(cb)),
            Item::Function(f) if f.name == entry_name => entry = Some(f.clone()),
            _ => {}
        }
    }
    if entry.is_none() {
        errors.push(Diagnostic::new(
            "<unknown>",
            1,
            1,
            format!("entry point `{entry_name}` not found"),
        ));
    }
    if target == Target::Compute5 && entry.as_ref().and_then(|f| f.numthreads).is_none() {
        errors.push(Diagnostic::new(
            "<unknown>",
            1,
            1,
            "compute entry point requires [numthreads(x,y,z)]",
        ));
    }
    if target != Target::Compute5 && entry.as_ref().is_some_and(|f| f.numthreads.is_some()) {
        errors.push(Diagnostic::new(
            "<unknown>",
            1,
            1,
            "numthreads is only valid on compute shaders",
        ));
    }
    if errors.is_empty() {
        Ok(Program {
            module: module.clone(),
            entry: entry.expect("checked above"),
            target,
            cbuffers,
            resources,
            structs,
        })
    } else {
        Err(errors)
    }
}

fn align_to(x: u32, a: u32) -> u32 {
    x.div_ceil(a) * a
}

fn layout_cbuffer(cb: &CBuffer) -> CBLayout {
    // Public HLSL packing rule: a value may not straddle a 16-byte boundary.
    // Rows of row-major matrices and columns of column-major matrices each
    // occupy a register boundary in this bounded implementation.
    let mut offset = 0u32;
    let mut variables = Vec::new();
    for field in &cb.fields {
        let row_major =
            field.semantic.as_deref() == Some("row_major=true") || cb.row_major.unwrap_or(false);
        let (size, align) = type_size_align_layout(&field.ty, row_major);
        let lane = offset % 16;
        if align == 16 || lane + size.min(16) > 16 {
            offset = align_to(offset, 16)
        }
        variables.push(CBVariable {
            name: field.name.clone(),
            ty: field.ty.clone(),
            offset,
            size,
            row_major,
        });
        offset += size;
    }
    let size = align_to(offset.max(4), 16);
    CBLayout {
        name: cb.name.clone(),
        register: cb.register,
        size_bytes: size,
        variables,
    }
}

pub fn type_size_align_layout(ty: &Type, row_major: bool) -> (u32, u32) {
    if let Type::Matrix { rows, cols } = ty {
        let vectors = if row_major { *rows } else { *cols };
        return (u32::from(vectors) * 16, 16);
    }
    if let Type::Array(element, count) = ty {
        // Legacy constant-buffer arrays are intentionally unpacked: every
        // element begins in a new four-component vector row.
        let (element_size, _) = type_size_align_layout(element, row_major);
        let stride = align_to(element_size.max(1), 16);
        return (stride * u32::try_from(*count).unwrap_or(u32::MAX), 16);
    }
    type_size_align(ty)
}

pub fn type_size_align(ty: &Type) -> (u32, u32) {
    match ty {
        Type::Bool(n) | Type::Int(n) | Type::UInt(n) | Type::Float(n) | Type::Min16Float(n) => {
            (u32::from(*n) * 4, 4)
        }
        Type::Matrix { rows, cols } => (u32::from(*rows) * u32::from(*cols) * 4, 16),
        _ => (4, 4),
    }
}
