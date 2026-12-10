// SPDX-License-Identifier: GPL-3.0-or-later
//! Reconstruction of the LLVM 3.7 records used by DXIL.
//!
//! Sources: LLVM 3.7 Bitcode File Format and Microsoft's public DXIL specification.
use crate::Error;
use crate::bitcode::{Block, Item, Record};
use crate::bitstream::decode_sign_rotated;
use std::collections::{BTreeMap, BTreeSet};

const MAX_VALUES: usize = 16_384;
const MAX_TYPES: usize = 4096;
const MAX_BLOCKS: usize = 512;
const MAX_STRING_BYTES: usize = 4096;
const MAX_METADATA_FIELDS: usize = 4096;
const MAX_SIGNATURE_ELEMENTS: usize = 16;
// Larger reflection inventories can still be inspected through the bounded
// raw bitcode reader. This cap applies to reconstructed resource metadata.
const MAX_RESOURCES: usize = 64;
// Shader flags from the public DXIL entry-point properties table. The
// double extensions bit is needed by Fma in addition to the doubles bit.
pub(crate) const SUPPORTED_SHADER_FLAGS: u64 = (1 << 0)
    | (1 << 1)
    | (1 << 2)
    | (1 << 4)
    | (1 << 6)
    | (1 << 8)
    | (1 << 19)
    | (1 << 20)
    | (1 << 27)
    | (1 << 28)
    | (1 << 30)
    | (1 << 31)
    | (1 << 32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Compute,
    Vertex,
    Pixel,
    Amplification,
    Mesh,
}

/// Mesh output topology values are the public DXIL MeshOutputTopology
/// encoding. Shader Model 6.5/6.6 defines line and triangle only; unlike
/// Metal, DXIL has no point mesh-output topology encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshOutputTopology {
    Line = 1,
    Triangle = 2,
}

impl MeshOutputTopology {
    pub fn vertices_per_primitive(self) -> u32 {
        match self {
            Self::Line => 2,
            Self::Triangle => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshState {
    pub max_vertices: u32,
    pub max_primitives: u32,
    pub topology: MeshOutputTopology,
    pub payload_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmplificationState {
    pub payload_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    Void,
    Int(u32),
    Float,
    Half,
    Double,
    Pointer {
        pointee: usize,
        address_space: u32,
    },
    Array {
        element: usize,
        count: u32,
    },
    Vector {
        element: usize,
        count: u32,
    },
    Struct(Vec<usize>),
    Function {
        result: usize,
        parameters: Vec<usize>,
    },
    Metadata,
    Label,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Constant {
    Undef,
    Null,
    Bits(u64),
    Aggregate(Vec<usize>),
    Data(Vec<u64>),
    Cast {
        opcode: u64,
        source_ty: usize,
        value: usize,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Constant(Constant),
    Function(String),
    Global,
    ResourceGlobal,
    Instruction,
    Argument,
}
#[derive(Clone, Debug)]
pub struct Value {
    pub ty: usize,
    pub kind: ValueKind,
}
#[derive(Clone, Debug)]
pub struct BasicBlock {
    pub instructions: Vec<Instruction>,
}
#[derive(Clone, Debug)]
pub struct Instruction {
    pub result: Option<usize>,
    pub op: Op,
}
#[derive(Clone, Debug)]
pub enum Op {
    Bin {
        opcode: u64,
        lhs: usize,
        rhs: usize,
    },
    Cast {
        opcode: u64,
        value: usize,
    },
    Compare {
        predicate: u64,
        lhs: usize,
        rhs: usize,
    },
    Select {
        condition: usize,
        yes: usize,
        no: usize,
    },
    Phi(Vec<(usize, usize)>),
    Extract {
        aggregate: usize,
        indices: Vec<usize>,
    },
    ExtractElement {
        vector: usize,
        index: usize,
    },
    Call {
        opcode: u32,
        args: Vec<usize>,
    },
    Gep {
        pointer: usize,
        indices: Vec<usize>,
    },
    Load {
        pointer: usize,
    },
    Store {
        pointer: usize,
        value: usize,
    },
    Branch(usize),
    CondBranch {
        condition: usize,
        yes: usize,
        no: usize,
    },
    Return,
    Unreachable,
    Switch {
        value: usize,
        default: usize,
        cases: Vec<(usize, usize)>,
    },
}
#[derive(Clone, Debug)]
pub struct Resource {
    pub class: u32,
    pub id: u32,
    pub space: u32,
    pub binding: u32,
    pub count: u32,
    pub shape: u32,
    pub stride: Option<u32>,
    pub component_type: Option<u32>,
}
#[derive(Clone, Debug)]
pub struct Signature {
    pub id: u32,
    pub name: String,
    pub rows: u32,
    pub columns: u32,
    pub component_type: u32,
    pub semantic_kind: u32,
    pub semantic_index: u32,
    pub interpolation: u32,
    pub start_row: u32,
    pub start_column: u32,
}
#[derive(Clone, Debug)]
pub struct Module {
    pub stage: Stage,
    pub shader_model: (u32, u32),
    pub dxil_version: (u32, u32),
    pub shader_flags: u64,
    pub metadata: Metadata,
    pub target_triple: String,
    pub data_layout: String,
    pub type_names: BTreeMap<usize, String>,
    pub value_names: BTreeMap<usize, String>,
    pub block_names: BTreeMap<usize, String>,
    pub entry: String,
    pub threads: [u32; 3],
    pub types: Vec<Type>,
    pub values: Vec<Value>,
    pub blocks: Vec<BasicBlock>,
    pub resources: Vec<Resource>,
    pub inputs: Vec<Signature>,
    pub outputs: Vec<Signature>,
    /// Mesh-shader per-primitive outputs. DXIL stores these in the third
    /// (`PatchConstOrPrim`) signature list; the field remains empty for other
    /// stages.
    pub primitive_outputs: Vec<Signature>,
    pub mesh: Option<MeshState>,
    pub amplification: Option<AmplificationState>,
}
impl Module {
    pub fn value_type(&self, id: usize) -> Result<&Type, Error> {
        let value = self
            .values
            .get(id)
            .ok_or(Error::InvalidDxil("value reference"))?;
        self.types
            .get(value.ty)
            .ok_or(Error::InvalidDxil("value type"))
    }

    pub fn constant_bits(&self, id: usize) -> Result<u64, Error> {
        match &self
            .values
            .get(id)
            .ok_or(Error::InvalidDxil("value reference"))?
            .kind
        {
            ValueKind::Constant(Constant::Bits(bits)) => Ok(*bits),
            ValueKind::Constant(Constant::Null) => Ok(0),
            _ => Err(Error::InvalidDxil("expected constant scalar")),
        }
    }
}
fn invalid(reason: &'static str) -> Error {
    Error::InvalidDxil(reason)
}
fn unsupported(reason: &'static str) -> Error {
    Error::Unsupported(reason)
}
fn index(n: u64) -> Result<usize, Error> {
    usize::try_from(n).map_err(|_| invalid("index overflow"))
}
fn number(n: u64) -> Result<u32, Error> {
    u32::try_from(n).map_err(|_| invalid("integer overflow"))
}
fn at(v: &[u64], n: usize) -> Result<u64, Error> {
    v.get(n).copied().ok_or(invalid("missing record operand"))
}
fn length(v: &[u64], n: usize) -> Result<(), Error> {
    if v.len() == n {
        Ok(())
    } else {
        Err(invalid("wrong record arity"))
    }
}
fn records(block: &Block) -> impl Iterator<Item = &Record> {
    block.items.iter().filter_map(|item| match item {
        Item::Record(r) => Some(r),
        _ => None,
    })
}
fn children(block: &Block, id: u64) -> impl Iterator<Item = &Block> {
    block.items.iter().filter_map(move |item| match item {
        Item::Block(b) if b.id == id => Some(b),
        _ => None,
    })
}
fn only_child(block: &Block, id: u64) -> Result<&Block, Error> {
    let mut found = children(block, id);
    let result = found.next().ok_or(invalid("missing block"))?;
    if found.next().is_some() {
        return Err(invalid("duplicate block"));
    }
    Ok(result)
}
fn text_bytes(data: &[u64]) -> Result<String, Error> {
    if data.len() > MAX_STRING_BYTES {
        return Err(Error::Limit("LLVM string size"));
    }
    let bytes = data
        .iter()
        .map(|&b| u8::try_from(b).map_err(|_| invalid("string character")))
        .collect::<Result<Vec<_>, _>>()?;
    String::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8 string"))
}
fn parse_types(block: &Block) -> Result<(Vec<Type>, BTreeMap<usize, String>), Error> {
    let mut types = Vec::new();
    let mut names = BTreeMap::new();
    let mut count = None;
    let mut struct_name = None;
    for record in records(block) {
        let a = &record.operands;
        if record.code == 1 {
            length(a, 1)?;
            if count.replace(index(a[0])?).is_some() {
                return Err(invalid("duplicate type count"));
            }
            continue;
        }
        let ty = match record.code {
            2 => {
                length(a, 0)?;
                Type::Void
            }
            3 => {
                length(a, 0)?;
                Type::Float
            }
            4 => {
                length(a, 0)?;
                Type::Double
            }
            5 => {
                length(a, 0)?;
                Type::Label
            }
            7 => {
                length(a, 1)?;
                Type::Int(number(a[0])?)
            }
            8 => {
                if !(1..=2).contains(&a.len()) {
                    return Err(invalid("pointer type operands"));
                }
                Type::Pointer {
                    pointee: index(at(a, 0)?)?,
                    address_space: number(a.get(1).copied().unwrap_or(0))?,
                }
            }
            11 => {
                length(a, 2)?;
                Type::Array {
                    element: index(a[1])?,
                    count: number(a[0])?,
                }
            }
            12 => {
                length(a, 2)?;
                Type::Vector {
                    element: index(a[1])?,
                    count: number(a[0])?,
                }
            }
            16 => {
                length(a, 0)?;
                Type::Metadata
            }
            10 => {
                length(a, 0)?;
                Type::Half
            }
            18 | 20 => {
                let name = struct_name.take();
                if (record.code == 20) != name.is_some() {
                    return Err(invalid("structure name record"));
                }
                if let Some(name) = name {
                    if names.values().any(|previous| previous == &name) {
                        return Err(invalid("duplicate structure name"));
                    }
                    names.insert(types.len(), name);
                }
                if at(a, 0)? != 0 {
                    return Err(unsupported("packed structure"));
                }
                Type::Struct(a[1..].iter().map(|&n| index(n)).collect::<Result<_, _>>()?)
            }
            19 => {
                let name = text_bytes(a)?;
                if name.is_empty() || struct_name.replace(name).is_some() {
                    return Err(invalid("structure name"));
                }
                continue;
            }
            21 => {
                if at(a, 0)? != 0 {
                    return Err(unsupported("variadic function"));
                }
                Type::Function {
                    result: index(at(a, 1)?)?,
                    parameters: a[2..].iter().map(|&n| index(n)).collect::<Result<_, _>>()?,
                }
            }
            _ => return Err(unsupported("LLVM type")),
        };
        if struct_name.is_some() {
            return Err(invalid("structure name without structure"));
        }
        if types.len() >= MAX_TYPES {
            return Err(Error::Limit("type count"));
        }
        types.push(ty);
    }
    if count != Some(types.len()) || struct_name.is_some() {
        return Err(invalid("type count mismatch"));
    }
    for ty in &types {
        let refs: Vec<usize> = match ty {
            Type::Pointer { pointee, .. } => vec![*pointee],
            Type::Array { element, .. } | Type::Vector { element, .. } => vec![*element],
            Type::Struct(fields) => fields.clone(),
            Type::Function { result, parameters } => std::iter::once(*result)
                .chain(parameters.iter().copied())
                .collect(),
            Type::Int(0) => return Err(invalid("zero-width integer")),
            Type::Int(w) if *w > 64 => return Err(unsupported("integer width")),
            _ => vec![],
        };
        if refs.iter().any(|&id| id >= types.len()) {
            return Err(invalid("type reference"));
        }
    }
    Ok((types, names))
}
fn add_value(values: &mut Vec<Value>, ty: usize, kind: ValueKind) -> Result<usize, Error> {
    if values.len() >= MAX_VALUES {
        return Err(Error::Limit("value count"));
    }
    let id = values.len();
    values.push(Value { ty, kind });
    Ok(id)
}
fn parse_constants(block: &Block, types: &[Type], values: &mut Vec<Value>) -> Result<(), Error> {
    let mut current = None;
    for record in records(block) {
        let a = &record.operands;
        if record.code == 1 {
            length(a, 1)?;
            let t = index(a[0])?;
            if t >= types.len() {
                return Err(invalid("constant type"));
            }
            current = Some(t);
            continue;
        }
        let ty = current.ok_or(invalid("constant without type"))?;
        let constant = match record.code {
            2 => {
                length(a, 0)?;
                Constant::Null
            }
            3 => {
                length(a, 0)?;
                Constant::Undef
            }
            4 => {
                length(a, 1)?;
                let Type::Int(width) = types[ty] else {
                    return Err(invalid("integer constant type"));
                };
                let bits = decode_sign_rotated(a[0]) as u64;
                Constant::Bits(if width == 64 {
                    bits
                } else {
                    bits & ((1u64 << width) - 1)
                })
            }
            6 => {
                length(a, 1)?;
                if !matches!(types[ty], Type::Float | Type::Half | Type::Double) {
                    return Err(invalid("float constant type"));
                }
                Constant::Bits(a[0])
            }
            7 => Constant::Aggregate(a.iter().map(|&n| index(n)).collect::<Result<_, _>>()?),
            11 => {
                length(a, 3)?;
                let opcode = a[0];
                let source_ty = index(a[1])?;
                let value = index(a[2])?;
                if source_ty >= types.len() || value >= MAX_VALUES {
                    return Err(invalid("constant cast operand"));
                }
                Constant::Cast {
                    opcode,
                    source_ty,
                    value,
                }
            }
            22 => {
                let (element, count) = match types[ty] {
                    Type::Array { element, count } | Type::Vector { element, count } => {
                        (element, count)
                    }
                    _ => return Err(invalid("data constant type")),
                };
                if index(count.into())? != a.len() {
                    return Err(invalid("data constant length"));
                }
                let width = match types[element] {
                    Type::Int(bits) => bits,
                    Type::Float => 32,
                    Type::Half => 16,
                    Type::Double => 64,
                    _ => return Err(invalid("data constant element type")),
                };
                if width < 64 && a.iter().any(|bits| *bits >= (1u64 << width)) {
                    return Err(invalid("data constant width"));
                }
                Constant::Data(a.clone())
            }
            _ => return Err(unsupported("LLVM constant record")),
        };
        add_value(values, ty, ValueKind::Constant(constant))?;
    }
    Ok(())
}

fn constant_cast_valid(opcode: u64, source: &Type, dest: &Type) -> bool {
    fn int(ty: &Type) -> Option<u32> {
        match ty {
            Type::Int(width) => Some(*width),
            _ => None,
        }
    }
    fn float(ty: &Type) -> Option<u32> {
        match ty {
            Type::Half => Some(16),
            Type::Float => Some(32),
            Type::Double => Some(64),
            _ => None,
        }
    }
    fn scalar_width(ty: &Type) -> Option<u32> {
        int(ty).or_else(|| float(ty))
    }
    match opcode {
        0 => int(source).zip(int(dest)).is_some_and(|(a, b)| a > b),
        1 | 2 => int(source).zip(int(dest)).is_some_and(|(a, b)| a < b),
        3 | 4 => float(source).is_some() && int(dest).is_some(),
        5 | 6 => int(source).is_some() && float(dest).is_some(),
        7 => float(source).zip(float(dest)).is_some_and(|(a, b)| a > b),
        8 => float(source).zip(float(dest)).is_some_and(|(a, b)| a < b),
        9 => matches!(source, Type::Pointer { .. }) && int(dest).is_some(),
        10 => int(source).is_some() && matches!(dest, Type::Pointer { .. }),
        11 => {
            scalar_width(source)
                .zip(scalar_width(dest))
                .is_some_and(|(a, b)| a == b)
                || matches!((source,dest),(Type::Pointer{address_space:a,..},Type::Pointer{address_space:b,..}) if a==b)
        }
        12 => {
            matches!((source,dest),(Type::Pointer{address_space:a,..},Type::Pointer{address_space:b,..}) if a!=b)
        }
        _ => false,
    }
}
fn validate_constant_table(types: &[Type], values: &[Value]) -> Result<(), Error> {
    fn visit(
        id: usize,
        types: &[Type],
        values: &[Value],
        state: &mut [u8],
        depth: usize,
    ) -> Result<(), Error> {
        if depth > 64 {
            return Err(Error::Limit("constant reference depth"));
        }
        let value = values.get(id).ok_or(invalid("constant reference"))?;
        if state[id] == 2 {
            return Ok(());
        }
        if state[id] == 1 {
            return Err(invalid("cyclic constant reference"));
        }
        let ValueKind::Constant(constant) = &value.kind else {
            return Ok(());
        };
        let ty = types.get(value.ty).ok_or(invalid("constant type"))?;
        state[id] = 1;
        match constant {
            Constant::Aggregate(operands) => {
                let mut visit_operand = |operand: usize, expected: usize| -> Result<(), Error> {
                    if !matches!(values.get(operand),Some(Value{ty,kind:ValueKind::Constant(_)}) if *ty==expected)
                    {
                        return Err(invalid("aggregate constant operand"));
                    }
                    visit(operand, types, values, state, depth + 1)
                };
                match ty {
                    Type::Struct(fields) => {
                        if fields.len() != operands.len() {
                            return Err(invalid("aggregate constant length"));
                        }
                        for (&operand, &field) in operands.iter().zip(fields) {
                            visit_operand(operand, field)?;
                        }
                    }
                    Type::Array { element, count } | Type::Vector { element, count } => {
                        if operands.len() != *count as usize {
                            return Err(invalid("aggregate constant length"));
                        }
                        for &operand in operands {
                            visit_operand(operand, *element)?;
                        }
                    }
                    _ => return Err(invalid("aggregate constant type")),
                }
            }
            Constant::Cast {
                opcode,
                source_ty,
                value: source,
            } => {
                let operand = values
                    .get(*source)
                    .ok_or(invalid("constant cast reference"))?;
                if operand.ty != *source_ty
                    || !matches!(
                        operand.kind,
                        ValueKind::Constant(_)
                            | ValueKind::Global
                            | ValueKind::ResourceGlobal
                            | ValueKind::Function(_)
                    )
                    || !constant_cast_valid(*opcode, &types[*source_ty], ty)
                {
                    return Err(invalid("constant cast type"));
                }
                visit(*source, types, values, state, depth + 1)?;
            }
            Constant::Null | Constant::Undef => {
                if matches!(
                    ty,
                    Type::Void | Type::Metadata | Type::Label | Type::Function { .. }
                ) {
                    return Err(invalid("null or undef constant type"));
                }
            }
            Constant::Bits(bits) => {
                let width = match ty {
                    Type::Int(n) => *n,
                    Type::Half => 16,
                    Type::Float => 32,
                    Type::Double => 64,
                    _ => return Err(invalid("scalar constant type")),
                };
                if width < 64 && *bits >= (1u64 << width) {
                    return Err(invalid("scalar constant width"));
                }
            }
            Constant::Data(_) => {} // element type, width and length checked during decoding
        }
        state[id] = 2;
        Ok(())
    }
    let mut state = vec![0; values.len()];
    for id in 0..values.len() {
        visit(id, types, values, &mut state, 0)?;
    }
    Ok(())
}
#[derive(Clone, Debug)]
pub enum MetadataNode {
    Text(String),
    Value(usize),
    Node(Vec<u64>),
}
#[derive(Clone, Debug, Default)]
pub struct Metadata {
    /// LLVM metadata nodes in stream order. Node edges are encoded one-based;
    /// named metadata roots and attachments are encoded zero-based.
    pub nodes: Vec<MetadataNode>,
    pub names: BTreeMap<String, Vec<u64>>,
    pub kinds: BTreeMap<u64, String>,
    pub attachments: Vec<MetadataAttachment>,
}
#[derive(Clone, Debug)]
pub struct MetadataAttachment {
    pub instruction: Option<usize>,
    pub kind: u64,
    pub node: u64,
}
impl Metadata {
    fn parse(block: &Block, values: &[Value]) -> Result<Self, Error> {
        let mut md = Self::default();
        md.extend(block, values)?;
        Ok(md)
    }
    fn extend(&mut self, block: &Block, values: &[Value]) -> Result<(), Error> {
        let mut name = None;
        for r in records(block) {
            let a = &r.operands;
            if a.len() > MAX_METADATA_FIELDS {
                return Err(Error::Limit("metadata record fields"));
            }
            let item = match r.code {
                1 => MetadataNode::Text(text_bytes(a)?),
                2 => {
                    length(a, 2)?;
                    let id = index(a[1])?;
                    if values.get(id).is_none_or(|v| v.ty != a[0] as usize) {
                        return Err(invalid("metadata value type"));
                    }
                    MetadataNode::Value(id)
                }
                3 | 5 => MetadataNode::Node(a.clone()),
                4 => {
                    if name.replace(text_bytes(a)?).is_some() {
                        return Err(invalid("unpaired metadata name"));
                    }
                    continue;
                }
                10 => {
                    let key = name.take().ok_or(invalid("metadata name"))?;
                    if self.names.len() >= MAX_VALUES {
                        return Err(Error::Limit("named metadata count"));
                    }
                    if self.names.insert(key, a.clone()).is_some() {
                        return Err(invalid("duplicate named metadata"));
                    }
                    continue;
                }
                6 => {
                    self.kind(a)?;
                    continue;
                }
                _ => return Err(unsupported("LLVM metadata record")),
            };
            if self.nodes.len() >= MAX_VALUES {
                return Err(Error::Limit("metadata count"));
            }
            self.nodes.push(item);
        }
        if name.is_some() {
            return Err(invalid("unpaired metadata name"));
        }
        for item in &self.nodes {
            if matches!(item,MetadataNode::Node(fields) if fields.iter().any(|&n|n>self.nodes.len() as u64))
            {
                return Err(invalid("metadata reference"));
            }
        }
        for fields in self.names.values() {
            if fields.iter().any(|&n| n >= self.nodes.len() as u64) {
                return Err(invalid("named metadata reference"));
            }
        }
        Ok(())
    }
    fn attachments(&mut self, body: &Block, blocks: &[BasicBlock]) -> Result<(), Error> {
        let instruction_count = blocks
            .iter()
            .map(|block| block.instructions.len())
            .sum::<usize>();
        for child in children(body, 16) {
            for r in records(child) {
                if r.code != 11 {
                    return Err(unsupported("metadata attachment record"));
                }
                let a = &r.operands;
                let (instruction, pairs) = if a.len() % 2 == 1 {
                    let instruction = index(a[0])?;
                    if instruction >= instruction_count {
                        return Err(invalid("metadata attachment instruction"));
                    }
                    (Some(instruction), &a[1..])
                } else {
                    (None, a.as_slice())
                };
                if pairs.is_empty() {
                    return Err(invalid("empty metadata attachment"));
                }
                for [kind, node] in pairs.as_chunks::<2>().0 {
                    if !self.kinds.contains_key(kind) {
                        return Err(invalid("metadata attachment kind"));
                    }
                    self.node(
                        node.checked_add(1)
                            .ok_or(invalid("metadata attachment ID"))?,
                    )?;
                    if self.attachments.len() >= MAX_VALUES {
                        return Err(Error::Limit("metadata attachments"));
                    }
                    self.attachments.push(MetadataAttachment {
                        instruction,
                        kind: *kind,
                        node: *node,
                    });
                }
            }
        }
        Ok(())
    }
    fn kind(&mut self, a: &[u64]) -> Result<(), Error> {
        let id = at(a, 0)?;
        if self.kinds.len() >= MAX_VALUES {
            return Err(Error::Limit("metadata kind count"));
        }
        let name = text_bytes(&a[1..])?;
        if name.is_empty() || self.kinds.insert(id, name).is_some() {
            return Err(invalid("metadata kind"));
        }
        Ok(())
    }
    fn get(&self, id: u64) -> Result<&MetadataNode, Error> {
        self.nodes
            .get(index(id.checked_sub(1).ok_or(invalid("null metadata"))?)?)
            .ok_or(invalid("metadata reference"))
    }
    fn node(&self, id: u64) -> Result<&[u64], Error> {
        match self.get(id)? {
            MetadataNode::Node(node) => Ok(node),
            _ => Err(invalid("expected metadata node")),
        }
    }
    fn named(&self, name: &str) -> Result<&[u64], Error> {
        let ids = self
            .names
            .get(name)
            .ok_or(invalid("required named metadata"))?;
        length(ids, 1)?;
        self.node(ids[0] + 1)
    }
    fn value(&self, id: u64) -> Result<usize, Error> {
        match self.get(id)? {
            MetadataNode::Value(value) => Ok(*value),
            _ => Err(invalid("expected metadata value")),
        }
    }
    fn text(&self, id: u64) -> Result<&str, Error> {
        match self.get(id)? {
            MetadataNode::Text(s) => Ok(s),
            _ => Err(invalid("expected metadata string")),
        }
    }
    fn bits(&self, id: u64, values: &[Value], types: &[Type], width: u32) -> Result<u64, Error> {
        let value = self.value(id)?;
        if types[values[value].ty] != Type::Int(width) {
            return Err(invalid("metadata integer type"));
        }
        match values[value].kind {
            ValueKind::Constant(Constant::Bits(n)) => Ok(n),
            ValueKind::Constant(Constant::Null) => Ok(0),
            _ => Err(invalid("metadata integer")),
        }
    }
    fn int(&self, id: u64, values: &[Value], types: &[Type]) -> Result<u32, Error> {
        number(self.bits(id, values, types, 32)?)
    }
    fn field_annotation(
        &self,
        id: u64,
        values: &[Value],
        types: &[Type],
        budget: &mut usize,
    ) -> Result<(), Error> {
        let fields = self.node(id)?;
        let (pairs, remainder) = fields.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(invalid("field annotation pairs"));
        }
        *budget = budget
            .checked_sub(pairs.len())
            .ok_or(Error::Limit("type annotations"))?;
        let mut tags = BTreeSet::new();
        for pair in pairs {
            let tag = self.int(pair[0], values, types)?;
            if !tags.insert(tag) {
                return Err(invalid("duplicate field annotation tag"));
            }
            match tag {
                3 | 5 | 7 => {
                    self.int(pair[1], values, types)?;
                }
                4 | 6 => {
                    self.text(pair[1])?;
                }
                // Preserve other annotation properties in the original
                // metadata graph. Their referenced nodes were checked on
                // reading the metadata table.
                _ => {
                    self.get(pair[1])?;
                }
            }
        }
        Ok(())
    }
    fn type_annotations(&self, values: &[Value], types: &[Type]) -> Result<(), Error> {
        let Some(roots) = self.names.get("dx.typeAnnotations") else {
            return Ok(());
        };
        let mut budget = MAX_METADATA_FIELDS;
        let mut annotated = BTreeSet::new();
        for &root in roots {
            budget = budget
                .checked_sub(1)
                .ok_or(Error::Limit("type annotations"))?;
            let fields = self.node(root + 1)?;
            if fields.is_empty() {
                return Err(invalid("empty type annotation record"));
            }
            let tag = self.int(fields[0], values, types)?;
            let (pairs, remainder) = fields[1..].as_chunks::<2>();
            if !remainder.is_empty() {
                return Err(invalid("type annotation pairs"));
            }
            budget = budget
                .checked_sub(pairs.len())
                .ok_or(Error::Limit("type annotations"))?;
            for pair in pairs {
                let id = self.value(pair[0])?;
                let annotation = self.node(pair[1])?;
                if !annotated.insert((tag, id)) {
                    return Err(invalid("duplicate annotated value"));
                }
                match tag {
                    0 => {
                        let ValueKind::Constant(Constant::Undef) = values[id].kind else {
                            return Err(invalid("struct annotation placeholder"));
                        };
                        let Type::Struct(members) = &types[values[id].ty] else {
                            return Err(invalid("struct annotation type"));
                        };
                        if annotation.len() != members.len() + 1 {
                            return Err(invalid("struct annotation field count"));
                        }
                        self.int(annotation[0], values, types)?;
                        budget = budget
                            .checked_sub(members.len())
                            .ok_or(Error::Limit("type annotations"))?;
                        for &field in &annotation[1..] {
                            self.field_annotation(field, values, types, &mut budget)?;
                        }
                    }
                    1 => {
                        if !matches!(values[id].kind, ValueKind::Function(_)) {
                            return Err(invalid("function annotation target"));
                        }
                        let (_, parameters) = function_type(types, values[id].ty)?;
                        if annotation.len() != parameters.len() + 1 {
                            return Err(invalid("function annotation parameter count"));
                        }
                        budget = budget
                            .checked_sub(annotation.len())
                            .ok_or(Error::Limit("type annotations"))?;
                        for &parameter in annotation {
                            let fields = self.node(parameter)?;
                            length(fields, 3)?;
                            self.int(fields[0], values, types)?;
                            self.field_annotation(fields[1], values, types, &mut budget)?;
                            let indices = self.node(fields[2])?;
                            budget = budget
                                .checked_sub(indices.len())
                                .ok_or(Error::Limit("type annotations"))?;
                            for &index in indices {
                                self.int(index, values, types)?;
                            }
                        }
                    }
                    _ => return Err(unsupported("type annotation kind")),
                }
            }
            if tag > 1 {
                return Err(unsupported("type annotation kind"));
            }
        }
        Ok(())
    }
    fn signatures(
        &self,
        id: u64,
        values: &[Value],
        types: &[Type],
    ) -> Result<Vec<Signature>, Error> {
        if id == 0 {
            return Ok(vec![]);
        }
        let elements = self.node(id)?;
        if elements.len() > MAX_SIGNATURE_ELEMENTS {
            return Err(Error::Limit("signature element count"));
        }
        elements
            .iter()
            .map(|&id| {
                let fields = self.node(id)?;
                length(fields, 11)?;
                let indices = self.node(fields[4])?;
                length(indices, 1)?;
                let signature = Signature {
                    id: self.int(fields[0], values, types)?,
                    name: self.text(fields[1])?.to_owned(),
                    rows: self.int(fields[6], values, types)?,
                    columns: number(self.bits(fields[7], values, types, 8)?)?,
                    component_type: number(self.bits(fields[2], values, types, 8)?)?,
                    semantic_kind: number(self.bits(fields[3], values, types, 8)?)?,
                    semantic_index: self.int(indices[0], values, types)?,
                    interpolation: number(self.bits(fields[5], values, types, 8)?)?,
                    start_row: self.int(fields[8], values, types)?,
                    start_column: number(self.bits(fields[9], values, types, 8)?)?,
                };
                if !matches!(signature.component_type, 4 | 5 | 9)
                    || signature.semantic_index != 0
                    || !matches!(signature.semantic_kind, 0 | 3 | 4 | 5 | 10 | 16 | 27)
                    || !matches!(signature.interpolation, 0 | 1 | 2 | 4)
                    || (signature.interpolation == 4 && signature.semantic_kind != 3)
                    || signature.start_column != 0
                    || (fields[10] != 0 && !self.node(fields[10])?.is_empty())
                {
                    return Err(unsupported("signature metadata execution profile"));
                }
                Ok(signature)
            })
            .collect()
    }
    fn resources(
        &self,
        fields: &[u64],
        values: &[Value],
        types: &[Type],
    ) -> Result<Vec<Resource>, Error> {
        length(fields, 4)?;
        let mut result = Vec::new();
        for (class, &list) in fields.iter().enumerate() {
            if list == 0 {
                continue;
            }
            let ranges = self.node(list)?;
            if ranges.len() > MAX_RESOURCES - result.len() {
                return Err(Error::Limit("resource metadata count"));
            }
            for (range, &id) in ranges.iter().enumerate() {
                let f = self.node(id)?;
                length(
                    f,
                    match class {
                        0 => 9,
                        1 => 11,
                        _ => 8,
                    },
                )?;
                if self.int(f[0], values, types)? as usize != range {
                    return Err(invalid("resource range ID"));
                }
                let resource_value = self.value(f[1])?;
                if !matches!(
                    values[resource_value].kind,
                    ValueKind::ResourceGlobal | ValueKind::Constant(Constant::Undef)
                ) || !matches!(types[values[resource_value].ty], Type::Pointer { .. })
                {
                    return Err(invalid("resource metadata declaration"));
                }
                self.text(f[2])?;
                if class == 0 && self.int(f[7], values, types)? != 0 {
                    return Err(unsupported("multisample resource"));
                }
                if class == 1 {
                    for &flag in &f[7..10] {
                        if self.bits(flag, values, types, 1)? != 0 {
                            return Err(unsupported("UAV coherence/counter/ROV property"));
                        }
                    }
                }
                let mut stride = None;
                let mut component_type = None;
                let tags = f[f.len() - 1];
                if tags != 0 {
                    let (pairs, remainder) = self.node(tags)?.as_chunks::<2>();
                    if !remainder.is_empty() {
                        return Err(invalid("resource metadata tag/value pairs"));
                    }
                    for pair in pairs {
                        let value = self.int(pair[1], values, types)?;
                        match (class, self.int(pair[0], values, types)?) {
                            (0 | 1, 0) if component_type.replace(value).is_none() => {}
                            (0 | 1, 1) if stride.replace(value).is_none() => {}
                            _ => return Err(unsupported("resource metadata extension")),
                        }
                    }
                }
                result.push(Resource {
                    class: class as u32,
                    id: range as u32,
                    space: self.int(f[3], values, types)?,
                    binding: self.int(f[4], values, types)?,
                    count: self.int(f[5], values, types)?,
                    shape: self.int(f[6], values, types)?,
                    stride,
                    component_type,
                });
            }
        }
        Ok(result)
    }
}
fn function_type(types: &[Type], id: usize) -> Result<(usize, &[usize]), Error> {
    let mut t = types.get(id).ok_or(invalid("function type"))?;
    if let Type::Pointer { pointee, .. } = t {
        t = types.get(*pointee).ok_or(invalid("function pointer"))?;
    }
    match t {
        Type::Function { result, parameters } => Ok((*result, parameters)),
        _ => Err(invalid("expected function type")),
    }
}
fn pointer_type(types: &[Type], pointee: usize, address_space: u32) -> Result<usize, Error> {
    types
        .iter()
        .position(|t| {
            *t == Type::Pointer {
                pointee,
                address_space,
            }
        })
        .ok_or(invalid("pointer type missing"))
}
fn global_type(types: &[Type], id: usize, flags: u64) -> Result<usize, Error> {
    if flags & 2 != 0 {
        pointer_type(types, id, number(flags >> 2)?)
    } else {
        if !matches!(types.get(id), Some(Type::Pointer { .. })) {
            return Err(invalid("global type"));
        }
        Ok(id)
    }
}
/// Reconstruct typed LLVM/DXIL records before checking the execution profile.
pub fn decode_ir(blocks: &[Block]) -> Result<Module, Error> {
    let mut modules = blocks.iter().filter(|b| b.id == 8);
    let root = modules.next().ok_or(invalid("missing module"))?;
    if modules.next().is_some() {
        return Err(invalid("multiple modules"));
    }
    let (types, type_names) = parse_types(only_child(root, 17)?)?;
    let mut values = Vec::new();
    let mut entry_id = None;
    let mut global_initializers = Vec::new();
    let mut version = None;
    let mut triple = None;
    let mut data_layout = None;
    for item in &root.items {
        match item {
            Item::Record(r) => {
                let a = &r.operands;
                match r.code {
                    1 => {
                        length(a, 1)?;
                        if version.replace(a[0]).is_some() {
                            return Err(invalid("duplicate module version"));
                        }
                    }
                    2 => {
                        if triple.replace(text_bytes(a)?).is_some() {
                            return Err(invalid("duplicate target triple"));
                        }
                    }
                    3 => {
                        if data_layout.replace(text_bytes(a)?).is_some() {
                            return Err(invalid("duplicate data layout"));
                        }
                    }
                    5 | 6 | 11 | 13 => {
                        return Err(unsupported("module section or inline assembly"));
                    }
                    7 => {
                        let ty = global_type(&types, index(at(a, 0)?)?, at(a, 1)?)?;
                        let flags = at(a, 1)?;
                        let init = at(a, 2)?;
                        let linkage = at(a, 3)?;
                        let Type::Pointer {
                            pointee,
                            address_space,
                        } = types[ty]
                        else {
                            return Err(invalid("global pointer"));
                        };
                        if a.len() > 6 && a[6..].iter().any(|&n| n != 0) {
                            return Err(unsupported("global linkage property"));
                        }
                        if address_space == 3
                            && flags & 1 == 0
                            && init > 0
                            && matches!(linkage, 3 | 9)
                        {
                            let id = index(init - 1)?;
                            global_initializers.push((pointee, id));
                            add_value(&mut values, ty, ValueKind::Global)?;
                        } else if address_space == 1 && flags & 1 == 1 && init == 0 && linkage == 0
                        {
                            add_value(&mut values, ty, ValueKind::ResourceGlobal)?;
                        } else {
                            return Err(unsupported("LLVM global declaration profile"));
                        }
                    }
                    8 => {
                        let ty = index(at(a, 0)?)?;
                        if at(a, 1)? != 0 {
                            return Err(unsupported("calling convention"));
                        }
                        function_type(&types, ty)?;
                        // LLVM function values are typed pointers, even when the
                        // module record describes the pointee function type.
                        let ty = if matches!(types[ty], Type::Function { .. }) {
                            pointer_type(&types, ty, 0)?
                        } else {
                            ty
                        };
                        let id = add_value(&mut values, ty, ValueKind::Function(String::new()))?;
                        if at(a, 2)? == 0 && entry_id.replace(id).is_some() {
                            return Err(unsupported("multiple function definitions"));
                        }
                    }
                    _ => return Err(unsupported("LLVM module record")),
                }
            }
            Item::Block(b) if b.id == 11 => parse_constants(b, &types, &mut values)?,
            Item::Block(b) if matches!(b.id, 0 | 9 | 10 | 12 | 14 | 15 | 17 | 22) => {}
            Item::Block(_) => return Err(unsupported("LLVM module child block")),
        }
    }
    for (pointee, id) in global_initializers {
        if !matches!(values.get(id),Some(Value{ty,kind:ValueKind::Constant(Constant::Undef)}) if *ty==pointee)
        {
            return Err(invalid("TGSM global initializer"));
        }
    }
    if version != Some(1) {
        return Err(unsupported("LLVM module version"));
    }
    let target_triple = triple.ok_or(invalid("missing target triple"))?;
    if target_triple != "dxil-ms-dx" {
        return Err(invalid("target triple"));
    }
    let data_layout = data_layout.ok_or(invalid("missing data layout"))?;
    // Supported memory operations use aligned 32-bit elements. Restrict
    // contradictory endianness or default pointer width in the LLVM layout.
    if !data_layout.starts_with("e-")
        || data_layout.split('-').any(|part| {
            part.starts_with("p:") && !part.starts_with("p:32:")
                || part.starts_with("p0:") && !part.starts_with("p0:32:")
        })
    {
        return Err(unsupported("LLVM data layout"));
    }
    let entry_id = entry_id.ok_or(invalid("missing entry function"))?;
    let mut value_names = BTreeMap::new();
    for sym in children(root, 14) {
        for r in records(sym) {
            if r.code != 1 {
                return Err(unsupported("module symbol table record"));
            }
            let id = index(at(&r.operands, 0)?)?;
            let value = values.get_mut(id).ok_or(invalid("symbol value ID"))?;
            let name = text_bytes(&r.operands[1..])?;
            if name.is_empty() || value_names.insert(id, name.clone()).is_some() {
                return Err(invalid("duplicate or empty symbol name"));
            }
            if let ValueKind::Function(function) = &mut value.kind {
                *function = name;
            }
        }
    }
    let mut md = Metadata::parse(only_child(root, 15)?, &values)?;
    for kindblock in children(root, 22) {
        for record in records(kindblock) {
            if !matches!(record.code, 1 | 6) {
                return Err(unsupported("metadata kind record"));
            }
            md.kind(&record.operands)?;
        }
    }
    md.type_annotations(&values, &types)?;
    let model = md.named("dx.shaderModel")?;
    length(model, 3)?;
    let stage = match md.text(model[0])? {
        "cs" => Stage::Compute,
        "vs" => Stage::Vertex,
        "ps" => Stage::Pixel,
        "as" => Stage::Amplification,
        "ms" => Stage::Mesh,
        _ => return Err(unsupported("shader stage")),
    };
    let shader_model = (
        md.int(model[1], &values, &types)?,
        md.int(model[2], &values, &types)?,
    );
    if shader_model.0 != 6 || shader_model.1 > 6 {
        return Err(unsupported("shader model"));
    }
    let version_fields = md.named("dx.version")?;
    length(version_fields, 2)?;
    let dxil_version = (
        md.int(version_fields[0], &values, &types)?,
        md.int(version_fields[1], &values, &types)?,
    );
    if dxil_version != (1, shader_model.1) {
        return Err(invalid("DXIL version mismatch"));
    }
    if matches!(stage, Stage::Amplification | Stage::Mesh) && shader_model.1 < 5 {
        return Err(unsupported("mesh shader model"));
    }
    let entry = md.named("dx.entryPoints")?;
    length(entry, 5)?;
    if md.value(entry[0])? != entry_id {
        return Err(invalid("entry point reference"));
    }
    let name = md.text(entry[1])?.to_owned();
    if !matches!(&values[entry_id].kind,ValueKind::Function(n) if *n==name) {
        return Err(invalid("entry point name mismatch"));
    }
    let (result, parameters) = function_type(&types, values[entry_id].ty)?;
    if !parameters.is_empty() || types[result] != Type::Void {
        return Err(invalid("entry signature"));
    }
    let (inputs, outputs) = if entry[2] == 0 {
        (vec![], vec![])
    } else {
        let sig = md.node(entry[2])?;
        length(sig, 3)?;
        if sig[2] != 0 && stage != Stage::Mesh {
            return Err(unsupported("patch constant signature"));
        }
        (
            md.signatures(sig[0], &values, &types)?,
            md.signatures(sig[1], &values, &types)?,
        )
    };
    let primitive_outputs = if entry[2] == 0 {
        vec![]
    } else {
        let sig = md.node(entry[2])?;
        if sig[2] == 0 {
            vec![]
        } else {
            md.signatures(sig[2], &values, &types)?
        }
    };
    let resources = if entry[3] == 0 {
        vec![]
    } else {
        md.resources(md.node(entry[3])?, &values, &types)?
    };
    if md.names.contains_key("dx.resources") {
        let named = md.named("dx.resources")?;
        if entry[3] == 0 || named != md.node(entry[3])? {
            return Err(invalid("resource metadata mismatch"));
        }
    }
    let mut threads = [1, 1, 1];
    let mut num_threads = false;
    let mut shader_flags = None;
    let mut mesh_state = None;
    let mut amplification_state = None;
    if entry[4] != 0 {
        let props = md.node(entry[4])?;
        let (pairs, remainder) = props.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(invalid("shader properties"));
        }
        for pair in pairs {
            match md.int(pair[0], &values, &types)? {
                0 => {
                    let flags = md.bits(pair[1], &values, &types, 64)?;
                    if shader_flags.replace(flags).is_some() {
                        return Err(invalid("duplicate shader flags"));
                    }
                    if flags & !SUPPORTED_SHADER_FLAGS != 0 {
                        return Err(unsupported("shader flags"));
                    }
                }
                4 => {
                    if num_threads || stage != Stage::Compute {
                        return Err(invalid("thread dimensions property"));
                    }
                    let dims = md.node(pair[1])?;
                    length(dims, 3)?;
                    for (dst, &src) in threads.iter_mut().zip(dims) {
                        *dst = md.int(src, &values, &types)?;
                    }
                    num_threads = true;
                }
                9 => {
                    if stage != Stage::Mesh || mesh_state.is_some() {
                        return Err(invalid("mesh state property"));
                    }
                    let state = md.node(pair[1])?;
                    length(state, 5)?;
                    let dims = md.node(state[0])?;
                    length(dims, 3)?;
                    if num_threads {
                        return Err(invalid("duplicate thread dimensions"));
                    }
                    for (dst, &src) in threads.iter_mut().zip(dims) {
                        *dst = md.int(src, &values, &types)?;
                    }
                    num_threads = true;
                    let topology = match md.int(state[3], &values, &types)? {
                        1 => MeshOutputTopology::Line,
                        2 => MeshOutputTopology::Triangle,
                        _ => return Err(unsupported("mesh output topology")),
                    };
                    mesh_state = Some(MeshState {
                        max_vertices: md.int(state[1], &values, &types)?,
                        max_primitives: md.int(state[2], &values, &types)?,
                        topology,
                        payload_bytes: md.int(state[4], &values, &types)?,
                    });
                }
                10 => {
                    if stage != Stage::Amplification || amplification_state.is_some() {
                        return Err(invalid("amplification state property"));
                    }
                    let state = md.node(pair[1])?;
                    length(state, 2)?;
                    let dims = md.node(state[0])?;
                    length(dims, 3)?;
                    if num_threads {
                        return Err(invalid("duplicate thread dimensions"));
                    }
                    for (dst, &src) in threads.iter_mut().zip(dims) {
                        *dst = md.int(src, &values, &types)?;
                    }
                    num_threads = true;
                    amplification_state = Some(AmplificationState {
                        payload_bytes: md.int(state[1], &values, &types)?,
                    });
                }
                _ => return Err(unsupported("shader property")),
            }
        }
    }
    if matches!(stage, Stage::Compute | Stage::Amplification | Stage::Mesh) && !num_threads {
        return Err(invalid("missing threadgroup dimensions"));
    }
    match stage {
        Stage::Mesh if mesh_state.is_none() => return Err(invalid("missing mesh state")),
        Stage::Amplification if amplification_state.is_none() => {
            return Err(invalid("missing amplification state"));
        }
        Stage::Mesh | Stage::Amplification => {}
        _ if mesh_state.is_some() || amplification_state.is_some() => {
            return Err(invalid("mesh state outside mesh pipeline"));
        }
        _ => {}
    }
    let body = only_child(root, 12)?;
    let blocks = parse_body(body, &types, &mut values)?;
    validate_constant_table(&types, &values)?;
    let mut block_names = BTreeMap::new();
    for symbols in children(body, 14) {
        for r in records(symbols) {
            let id = index(at(&r.operands, 0)?)?;
            let name = text_bytes(&r.operands[1..])?;
            if name.is_empty() {
                return Err(invalid("empty local symbol name"));
            }
            match r.code {
                1 if id < values.len() => {
                    if value_names.insert(id, name).is_some() {
                        return Err(invalid("duplicate local value name"));
                    }
                }
                2 if id < blocks.len() => {
                    if block_names.insert(id, name).is_some() {
                        return Err(invalid("duplicate block name"));
                    }
                }
                _ => return Err(invalid("function symbol table record")),
            }
        }
    }
    let mut locals = children(body, 15);
    if let Some(local) = locals.next() {
        if locals.next().is_some() {
            return Err(invalid("duplicate function metadata block"));
        }
        md.extend(local, &values)?;
    }
    for kindblock in children(body, 22) {
        for record in records(kindblock) {
            if !matches!(record.code, 1 | 6) {
                return Err(unsupported("metadata kind record"));
            }
            md.kind(&record.operands)?;
        }
    }
    md.attachments(body, &blocks)?;
    let module = Module {
        stage,
        shader_model,
        dxil_version,
        shader_flags: shader_flags.unwrap_or(0),
        metadata: md,
        target_triple,
        data_layout,
        type_names,
        value_names,
        block_names,
        entry: name,
        threads,
        types,
        values,
        blocks,
        resources,
        inputs,
        outputs,
        primitive_outputs,
        mesh: mesh_state,
        amplification: amplification_state,
    };
    Ok(module)
}

/// Reconstruct and validate a module for execution.
pub fn decode(blocks: &[Block]) -> Result<Module, Error> {
    let module = decode_ir(blocks)?;
    crate::validate::validate(&module)?;
    Ok(module)
}

struct Operands<'a> {
    data: &'a [u64],
    pos: usize,
    next: usize,
}
impl<'a> Operands<'a> {
    fn take(&mut self) -> Result<u64, Error> {
        let n = at(self.data, self.pos)?;
        self.pos += 1;
        Ok(n)
    }
    fn id(&mut self) -> Result<usize, Error> {
        index(self.take()?)
    }
    fn relative(&mut self) -> Result<usize, Error> {
        let delta = number(self.take()?)?;
        Ok((self.next as u32).wrapping_sub(delta) as usize)
    }
    fn typed(
        &mut self,
        values: &[Value],
        types: &[Type],
        forward: &mut BTreeMap<usize, usize>,
    ) -> Result<(usize, usize), Error> {
        let id = self.relative()?;
        if let Some(value) = values.get(id) {
            return Ok((id, value.ty));
        }
        if id >= MAX_VALUES {
            return Err(invalid("forward value ID"));
        }
        let ty = self.id()?;
        if ty >= types.len() {
            return Err(invalid("forward value type"));
        }
        if forward.insert(id, ty).is_some_and(|prev| prev != ty) {
            return Err(invalid("inconsistent forward value type"));
        }
        Ok((id, ty))
    }
    fn done(&self) -> bool {
        self.pos == self.data.len()
    }
    fn finish(&self) -> Result<(), Error> {
        if self.done() {
            Ok(())
        } else {
            Err(invalid("unexpected instruction operands"))
        }
    }
}
fn parse_body(
    body: &Block,
    types: &[Type],
    values: &mut Vec<Value>,
) -> Result<Vec<BasicBlock>, Error> {
    let mut blocks = Vec::new();
    let mut declared = None;
    let mut forward = BTreeMap::new();
    let mut terminated = false;
    let mut instruction_count = 0usize;
    let bool_type = types.iter().position(|t| *t == Type::Int(1));
    for item in &body.items {
        let r = match item {
            Item::Block(b) if b.id == 11 => {
                if blocks
                    .iter()
                    .any(|b: &BasicBlock| !b.instructions.is_empty())
                {
                    return Err(invalid("constants after instructions"));
                }
                parse_constants(b, types, values)?;
                continue;
            }
            Item::Block(b) if matches!(b.id, 14 | 15 | 16 | 22) => continue,
            Item::Block(_) => return Err(unsupported("function child block")),
            Item::Record(r) => r,
        };
        let a = &r.operands;
        if r.code == 1 {
            length(a, 1)?;
            let count = index(a[0])?;
            if count == 0 || count > MAX_BLOCKS {
                return Err(Error::Limit("basic block count"));
            }
            if declared.replace(count).is_some() {
                return Err(invalid("duplicate basic block declaration"));
            }
            blocks.push(BasicBlock {
                instructions: vec![],
            });
            continue;
        }
        if matches!(r.code, 33 | 35) {
            return Err(unsupported("debug location record"));
        }
        let declared = declared.ok_or(invalid("missing block declaration"))?;
        if terminated {
            if blocks.len() >= declared {
                return Err(invalid("instructions after final terminator"));
            }
            blocks.push(BasicBlock {
                instructions: vec![],
            });
        }
        instruction_count += 1;
        if instruction_count > MAX_VALUES {
            return Err(Error::Limit("instruction count"));
        }
        let next = values.len();
        let mut p = Operands {
            data: a,
            pos: 0,
            next,
        };
        let (op, result_ty, terminator) = match r.code {
            2 => {
                let (lhs, ty) = p.typed(values, types, &mut forward)?;
                let rhs = p.relative()?;
                let opcode = p.take()?;
                // Overflow/fast-math flags carry optimization promises outside this
                // interpreter's execution profile. Reject nonzero flags.
                if !p.done() && p.take()? != 0 {
                    return Err(unsupported("binary instruction flags"));
                }
                (Op::Bin { opcode, lhs, rhs }, Some(ty), false)
            }
            3 => {
                let (value, _) = p.typed(values, types, &mut forward)?;
                let ty = p.id()?;
                let opcode = p.take()?;
                (Op::Cast { opcode, value }, Some(ty), false)
            }
            6 => {
                let (vector, vector_ty) = p.typed(values, types, &mut forward)?;
                let index = p.relative()?;
                let Type::Vector { element, .. } = types[vector_ty] else {
                    return Err(invalid("extractelement vector type"));
                };
                (Op::ExtractElement { vector, index }, Some(element), false)
            }
            28 => {
                let (lhs, _) = p.typed(values, types, &mut forward)?;
                let rhs = p.relative()?;
                let predicate = p.take()?;
                (
                    Op::Compare {
                        predicate,
                        lhs,
                        rhs,
                    },
                    Some(bool_type.ok_or(invalid("missing i1 type"))?),
                    false,
                )
            }
            29 => {
                let (yes, ty) = p.typed(values, types, &mut forward)?;
                let no = p.relative()?;
                let (condition, _) = p.typed(values, types, &mut forward)?;
                (Op::Select { condition, yes, no }, Some(ty), false)
            }
            16 => {
                let ty = p.id()?;
                let mut edges = Vec::new();
                while !p.done() {
                    let delta = decode_sign_rotated(p.take()?) as i128;
                    let value = usize::try_from(next as i128 - delta)
                        .map_err(|_| invalid("phi value offset"))?;
                    if value >= MAX_VALUES {
                        return Err(invalid("phi value ID"));
                    }
                    if value >= next && forward.insert(value, ty).is_some_and(|prev| prev != ty) {
                        return Err(invalid("phi forward type"));
                    }
                    edges.push((value, p.id()?));
                }
                (Op::Phi(edges), Some(ty), false)
            }
            26 => {
                let (aggregate, mut ty) = p.typed(values, types, &mut forward)?;
                let mut indices = Vec::new();
                while !p.done() {
                    let i = p.id()?;
                    ty = match types.get(ty) {
                        Some(Type::Struct(fields)) => {
                            *fields.get(i).ok_or(invalid("aggregate index"))?
                        }
                        Some(Type::Array { element, count }) if i < *count as usize => *element,
                        _ => return Err(invalid("extractvalue aggregate type")),
                    };
                    indices.push(i);
                }
                if indices.is_empty() {
                    return Err(invalid("extractvalue index"));
                }
                (Op::Extract { aggregate, indices }, Some(ty), false)
            }
            34 => {
                let _attrs = p.take()?;
                let cc = p.take()?;
                if cc & !(1 << 15) != 0 {
                    return Err(unsupported("call convention or flags"));
                }
                let explicit = if cc & (1 << 15) != 0 {
                    Some(p.id()?)
                } else {
                    None
                };
                let (callee, ty) = p.typed(values, types, &mut forward)?;
                let callee = values.get(callee).ok_or(invalid("forward call callee"))?;
                let ValueKind::Function(name) = &callee.kind else {
                    return Err(invalid("call target"));
                };
                let (result, params) = function_type(types, ty)?;
                if let Some(explicit) = explicit
                    && function_type(types, explicit)? != (result, params)
                {
                    return Err(invalid("call type mismatch"));
                }
                if !name.starts_with("dx.op.")
                    || params.is_empty()
                    || types[params[0]] != Type::Int(32)
                {
                    return Err(unsupported("non-DXIL call"));
                }
                let opcode_id = p.relative()?;
                let opcode = match values.get(opcode_id) {
                    Some(Value {
                        kind: ValueKind::Constant(Constant::Bits(n)),
                        ty,
                    }) if *ty == params[0] => number(*n)?,
                    _ => return Err(invalid("DXIL opcode constant")),
                };
                crate::validate::validate_name(opcode, name)?;
                if opcode == 59 {
                    let scalar = match types.get(result) {
                        Some(Type::Struct(fields)) => fields.first().and_then(|ty| types.get(*ty)),
                        _ => None,
                    };
                    let expected = if name.ends_with(".f32") {
                        Type::Float
                    } else {
                        Type::Int(32)
                    };
                    if scalar != Some(&expected) {
                        return Err(invalid("cbuffer overload mismatch"));
                    }
                }
                let mut args = Vec::new();
                for &param in &params[1..] {
                    let id = p.relative()?;
                    if id >= MAX_VALUES {
                        return Err(invalid("call argument ID"));
                    }
                    if let Some(value) = values.get(id) {
                        if value.ty != param {
                            return Err(invalid("call argument type"));
                        }
                    } else if forward.insert(id, param).is_some_and(|prev| prev != param) {
                        return Err(invalid("call forward argument type"));
                    }
                    args.push(id);
                }
                (
                    Op::Call { opcode, args },
                    (types[result] != Type::Void).then_some(result),
                    false,
                )
            }
            43 | 4 | 30 => {
                let explicit = if r.code == 43 {
                    if p.take()? > 1 {
                        return Err(invalid("GEP inbounds flag"));
                    }
                    Some(p.id()?)
                } else {
                    None
                };
                let (pointer, ty) = p.typed(values, types, &mut forward)?;
                let Type::Pointer {
                    pointee,
                    address_space,
                } = types.get(ty).ok_or(invalid("GEP type"))?
                else {
                    return Err(invalid("GEP pointer type"));
                };
                if explicit.is_some_and(|e| e != *pointee) {
                    return Err(invalid("GEP explicit type"));
                }
                let mut target = *pointee;
                let mut indices = Vec::new();
                while !p.done() {
                    let (id, _) = p.typed(values, types, &mut forward)?;
                    if !indices.is_empty() {
                        target = match types.get(target) {
                            Some(Type::Array { element, .. } | Type::Vector { element, .. }) => {
                                *element
                            }
                            Some(Type::Struct(fields)) => {
                                let field = values
                                    .get(id)
                                    .and_then(|value| match value.kind {
                                        ValueKind::Constant(Constant::Bits(bits)) => {
                                            usize::try_from(bits).ok()
                                        }
                                        ValueKind::Constant(Constant::Null) => Some(0),
                                        _ => None,
                                    })
                                    .ok_or(invalid("GEP structure index"))?;
                                *fields.get(field).ok_or(invalid("GEP structure field"))?
                            }
                            _ => return Err(unsupported("GEP aggregate shape")),
                        };
                    }
                    indices.push(id);
                }
                if indices.is_empty() {
                    return Err(invalid("GEP missing index"));
                }
                (
                    Op::Gep { pointer, indices },
                    Some(pointer_type(types, target, *address_space)?),
                    false,
                )
            }
            20 => {
                let (pointer, ty) = p.typed(values, types, &mut forward)?;
                let Type::Pointer { pointee, .. } =
                    types.get(ty).ok_or(invalid("load pointer type"))?
                else {
                    return Err(invalid("load pointer"));
                };
                if p.data.len() - p.pos == 3 && p.id()? != *pointee {
                    return Err(invalid("load explicit type"));
                }
                let _alignment = p.take()?;
                if p.take()? != 0 {
                    return Err(unsupported("volatile load"));
                }
                (Op::Load { pointer }, Some(*pointee), false)
            }
            44 | 24 => {
                let (pointer, _) = p.typed(values, types, &mut forward)?;
                let value = if r.code == 44 {
                    p.typed(values, types, &mut forward)?.0
                } else {
                    p.relative()?
                };
                let _alignment = p.take()?;
                if p.take()? != 0 {
                    return Err(unsupported("volatile store"));
                }
                (Op::Store { pointer, value }, None, false)
            }
            10 => (Op::Return, None, true),
            11 => {
                let yes = p.id()?;
                if p.done() {
                    (Op::Branch(yes), None, true)
                } else {
                    let no = p.id()?;
                    let condition = p.relative()?;
                    (Op::CondBranch { condition, yes, no }, None, true)
                }
            }
            12 => {
                let ty = p.id()?;
                let value = p.relative()?;
                if values.get(value).is_none_or(|v| v.ty != ty) {
                    return Err(invalid("switch type"));
                }
                let default = p.id()?;
                let mut cases = Vec::new();
                while !p.done() {
                    cases.push((p.id()?, p.id()?));
                }
                (
                    Op::Switch {
                        value,
                        default,
                        cases,
                    },
                    None,
                    true,
                )
            }
            15 => (Op::Unreachable, None, true),
            _ => return Err(unsupported("LLVM function instruction")),
        };
        p.finish()?;
        let result = result_ty
            .map(|ty| {
                if ty >= types.len() {
                    return Err(invalid("instruction result type"));
                }
                if forward.remove(&next).is_some_and(|expected| expected != ty) {
                    return Err(invalid("forward result type mismatch"));
                }
                add_value(values, ty, ValueKind::Instruction)
            })
            .transpose()?;
        blocks
            .last_mut()
            .ok_or(invalid("missing block"))?
            .instructions
            .push(Instruction { result, op });
        terminated = terminator;
    }
    if !terminated || declared != Some(blocks.len()) {
        return Err(invalid("unterminated or missing block"));
    }
    if !forward.is_empty() {
        return Err(invalid("unresolved forward value"));
    }
    Ok(blocks)
}
