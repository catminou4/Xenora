// SPDX-License-Identifier: GPL-3.0-or-later
//! Validate the bounded scalar DXIL execution profile against the decoded IR.
//! The accepted subset is deliberately narrower than the DXIL specification.

use crate::{
    Error,
    dxil::{Constant, Instruction, Module, Op, Resource, Signature, Stage, Type, ValueKind},
};
use std::collections::BTreeSet;

fn invalid(message: &'static str) -> Error {
    Error::InvalidDxil(message)
}

fn unsupported(message: &'static str) -> Error {
    Error::Unsupported(message)
}

fn require(condition: bool, message: &'static str) -> Result<(), Error> {
    if condition {
        Ok(())
    } else {
        Err(invalid(message))
    }
}

fn supported(condition: bool, message: &'static str) -> Result<(), Error> {
    if condition {
        Ok(())
    } else {
        Err(unsupported(message))
    }
}

/// Check the opcode against its official DXIL function class, including
/// overloaded suffixes supported by the execution profile.
pub(crate) fn validate_name(opcode: u32, name: &str) -> Result<(), Error> {
    let names: &[&str] = match opcode {
        4 => &["dx.op.loadInput.f32"],
        5 => &["dx.op.storeOutput.f32"],
        6 | 7 | 12..=29 => &["dx.op.unary.f32"],
        8..=11 => &["dx.op.isSpecialFloat.f32"],
        30 => &["dx.op.unary.i32"],
        31..=34 => &["dx.op.unaryBits.i32"],
        35..=36 => &["dx.op.binary.f32"],
        37..=40 => &["dx.op.binary.i32"],
        46 => &["dx.op.tertiary.f32"],
        47 => &["dx.op.tertiary.f64"],
        48..=49 => &["dx.op.tertiary.i32"],
        139 => &["dx.op.rawBufferLoad.i32"],
        140 => &["dx.op.rawBufferStore.i32"],
        54 => &["dx.op.dot2.f32"],
        55 => &["dx.op.dot3.f32"],
        56 => &["dx.op.dot4.f32"],
        57 => &["dx.op.createHandle"],
        59 => &["dx.op.cbufferLoadLegacy.i32", "dx.op.cbufferLoadLegacy.f32"],
        60 => &["dx.op.sample.f32"],
        62 => &["dx.op.sampleLevel.f32"],
        66 => &["dx.op.textureLoad.f32"],
        67 => &["dx.op.textureStore.f32"],
        68 => &["dx.op.bufferLoad.i32"],
        69 => &["dx.op.bufferStore.i32"],
        80 => &["dx.op.barrier"],
        82 => &["dx.op.discard"],
        93 => &["dx.op.threadId.i32"],
        94 => &["dx.op.groupId.i32"],
        95 => &["dx.op.threadIdInGroup.i32"],
        96 => &["dx.op.flattenedThreadIdInGroup.i32"],
        101 => &["dx.op.makeDouble.f64"],
        102 => &["dx.op.splitDouble.f64"],
        110 => &["dx.op.waveIsFirstLane"],
        111 => &["dx.op.waveGetLaneIndex"],
        112 => &["dx.op.waveGetLaneCount"],
        113 => &["dx.op.waveAnyTrue"],
        114 => &["dx.op.waveAllTrue"],
        117 => &["dx.op.waveReadLaneAt.i32"],
        118 => &["dx.op.waveReadLaneFirst.i32"],
        119 => &["dx.op.waveActiveOp.i32"],
        120 => &["dx.op.waveActiveBit.i32"],
        _ => return Err(unsupported("DXIL intrinsic opcode")),
    };
    require(names.contains(&name), "DXIL opcode/function name mismatch")
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::Int(1 | 8 | 32) | Type::Float | Type::Double)
}

fn integer(ty: &Type) -> bool {
    matches!(ty, Type::Int(1 | 8 | 32))
}

fn pointer_to_i32(module: &Module, ty: &Type) -> bool {
    matches!(ty, Type::Pointer{pointee,address_space:3}
        if module.types.get(*pointee)==Some(&Type::Int(32)))
}

fn handle(module: &Module, ty: &Type) -> bool {
    matches!(ty, Type::Struct(fields) if fields.len()==1 &&
        matches!(module.types.get(fields[0]), Some(Type::Pointer{pointee,address_space:0})
            if module.types.get(*pointee)==Some(&Type::Int(8))))
}

fn array_size(module: &Module, ty: &Type) -> Option<u32> {
    let Type::Pointer {
        pointee,
        address_space: 3,
    } = ty
    else {
        return None;
    };
    let Type::Array { element, count } = module.types.get(*pointee)? else {
        return None;
    };
    (module.types.get(*element) == Some(&Type::Int(32))).then_some(*count)
}

fn result<'a>(module: &'a Module, inst: &Instruction) -> Result<&'a Type, Error> {
    module.value_type(inst.result.ok_or(invalid("missing instruction result"))?)
}

fn no_result(inst: &Instruction) -> Result<(), Error> {
    require(inst.result.is_none(), "unexpected instruction result")
}

fn typed(module: &Module, id: usize, expected: &Type) -> Result<(), Error> {
    require(module.value_type(id)? == expected, "operand type")
}

fn result_type(module: &Module, inst: &Instruction, expected: &Type) -> Result<(), Error> {
    require(result(module, inst)? == expected, "result type")
}

fn literal(module: &Module, id: usize, ty: &Type) -> Result<u64, Error> {
    typed(module, id, ty)?;
    module.constant_bits(id)
}

fn unused(module: &Module, id: usize, expected: &Type) -> Result<(), Error> {
    typed(module, id, expected)?;
    require(
        matches!(module.values[id].kind, ValueKind::Constant(Constant::Undef)),
        "expected unused undef operand",
    )
}

fn ordinary(module: &Module, id: usize) -> Result<(), Error> {
    require(
        !matches!(
            module.values.get(id).map(|v| &v.kind),
            None | Some(
                ValueKind::Function(_)
                    | ValueKind::ResourceGlobal
                    | ValueKind::Argument
                    | ValueKind::Constant(Constant::Undef)
            )
        ),
        "undefined or unsupported operand",
    )?;
    if *module.value_type(id)? == Type::Double {
        require(
            module.shader_flags & (1 << 2) != 0,
            "missing double precision shader flag",
        )?;
    }
    if matches!(module.values[id].kind, ValueKind::Constant(Constant::Null)) {
        supported(scalar(module.value_type(id)?), "non-scalar null operand")?;
    }
    Ok(())
}

fn function_result_fields(
    module: &Module,
    inst: &Instruction,
    count: usize,
    component: Option<Type>,
) -> Result<(), Error> {
    let Type::Struct(fields) = result(module, inst)? else {
        return Err(invalid("intrinsic aggregate result"));
    };
    require(fields.len() == count, "intrinsic aggregate result count")?;
    let kind = &module.types[fields[0]];
    supported(
        matches!(kind, Type::Int(32) | Type::Float),
        "intrinsic aggregate component",
    )?;
    require(
        component.as_ref().is_none_or(|expected| expected == kind),
        "resource component type",
    )?;
    require(
        fields.iter().enumerate().all(|(i, &field)| {
            let expected = if count == 5 && i == count - 1 {
                &Type::Int(32)
            } else {
                kind
            };
            &module.types[field] == expected
        }),
        "intrinsic aggregate component mismatch",
    )
}

#[derive(Clone, Copy)]
struct Definition {
    block: usize,
    instruction: usize,
}

struct Analysis<'a> {
    module: &'a Module,
    definitions: Vec<Option<Definition>>,
    predecessors: Vec<BTreeSet<usize>>,
    dominators: Vec<Vec<bool>>,
}

impl Analysis<'_> {
    fn use_at(&self, id: usize, block: usize, instruction: usize) -> Result<(), Error> {
        let value = self
            .module
            .values
            .get(id)
            .ok_or(invalid("value reference"))?;
        if value.kind == ValueKind::Instruction {
            let def = self.definitions[id].ok_or(invalid("missing SSA definition"))?;
            require(
                if def.block == block {
                    def.instruction < instruction
                } else {
                    self.dominators[block][def.block]
                },
                "SSA use is not dominated by its definition",
            )?;
        }
        Ok(())
    }

    fn resource_handle(&self, id: usize) -> Result<&Resource, Error> {
        require(
            handle(self.module, self.module.value_type(id)?),
            "handle type",
        )?;
        let definition = self.definitions[id].ok_or(invalid("resource handle definition"))?;
        let Op::Call { opcode: 57, args } =
            &self.module.blocks[definition.block].instructions[definition.instruction].op
        else {
            return Err(unsupported("computed resource handle"));
        };
        require(args.len() == 4, "createHandle arity")?;
        let class = literal(self.module, args[0], &Type::Int(8))?;
        let range_id = literal(self.module, args[1], &Type::Int(32))?;
        self.module
            .resources
            .iter()
            .find(|r| u64::from(r.class) == class && u64::from(r.id) == range_id)
            .ok_or(invalid("unknown resource handle"))
    }

    fn buffer_offset(
        &self,
        resource: &Resource,
        id: usize,
        access_bytes: u32,
    ) -> Result<(), Error> {
        if resource.shape == 11 {
            return unused(self.module, id, &Type::Int(32));
        }
        let stride = resource.stride.ok_or(invalid("structured buffer stride"))?;
        typed(self.module, id, &Type::Int(32))?;
        ordinary(self.module, id)?;
        require(access_bytes <= stride, "structured access width")?;
        if let Ok(offset) = self.module.constant_bits(id) {
            require(
                offset.is_multiple_of(4) && offset + u64::from(access_bytes) <= u64::from(stride),
                "structured buffer element offset",
            )?;
        }
        Ok(())
    }

    fn validate_call(
        &self,
        block: usize,
        inst: &Instruction,
        opcode: u32,
        args: &[usize],
    ) -> Result<(), Error> {
        let m = self.module;
        let i32t = Type::Int(32);
        let i8t = Type::Int(8);
        let boolt = Type::Int(1);
        let float = Type::Float;
        match opcode {
            4 | 5 => {
                require(args.len() == 4, "signature intrinsic arity")?;
                supported(m.stage != Stage::Compute, "compute signature operation")?;
                let signatures = if opcode == 4 { &m.inputs } else { &m.outputs };
                let id = literal(m, args[0], &i32t)?;
                let sig = signatures
                    .iter()
                    .find(|s| u64::from(s.id) == id)
                    .ok_or(invalid("signature element"))?;
                let row = literal(m, args[1], &i32t)?;
                let col = literal(m, args[2], &i8t)?;
                require(
                    row < u64::from(sig.rows) && col < u64::from(sig.columns),
                    "signature coordinates",
                )?;
                if opcode == 4 {
                    unused(m, args[3], &i32t)?;
                    result_type(m, inst, &float)
                } else {
                    ordinary(m, args[3])?;
                    typed(m, args[3], &float)?;
                    no_result(inst)
                }
            }
            6..=40 | 46..=49 => {
                let arity = if opcode <= 34 {
                    1
                } else if opcode <= 40 {
                    2
                } else {
                    3
                };
                let arg_type = if matches!(opcode, 30..=34 | 37..=40 | 48..=49) {
                    &i32t
                } else if opcode == 47 {
                    let flags = (1 << 2) | (1 << 6);
                    require(m.shader_flags & flags == flags, "missing Fma shader flags")?;
                    &Type::Double
                } else {
                    &float
                };
                require(args.len() == arity, "arithmetic intrinsic arity")?;
                for &arg in args {
                    ordinary(m, arg)?;
                    typed(m, arg, arg_type)?;
                }
                let expected_result = if (8..=11).contains(&opcode) {
                    &boolt
                } else {
                    arg_type
                };
                result_type(m, inst, expected_result)
            }
            101 => {
                require(
                    m.shader_flags & (1 << 2) != 0,
                    "missing double precision shader flag",
                )?;
                require(args.len() == 2, "MakeDouble arity")?;
                for &arg in args {
                    ordinary(m, arg)?;
                    typed(m, arg, &i32t)?;
                }
                result_type(m, inst, &Type::Double)
            }
            102 => {
                require(args.len() == 1, "SplitDouble arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &Type::Double)?;
                function_result_fields(m, inst, 2, Some(i32t))
            }
            54..=56 => {
                require(
                    args.len() == 2 * (opcode as usize - 52),
                    "dot product arity",
                )?;
                for &arg in args {
                    typed(m, arg, &float)?;
                    ordinary(m, arg)?;
                }
                result_type(m, inst, &float)
            }
            57 => {
                require(args.len() == 4, "createHandle arity")?;
                require(handle(m, result(m, inst)?), "createHandle result type")?;
                self.resource_handle(inst.result.unwrap())?;
                supported(literal(m, args[2], &i32t)? == 0, "dynamic resource index")?;
                supported(
                    literal(m, args[3], &boolt)? == 0,
                    "nonuniform resource handle",
                )
            }
            59 => {
                require(args.len() == 2, "cbufferLoadLegacy arity")?;
                let resource = self.resource_handle(args[0])?;
                require(resource.class == 2, "constant buffer resource")?;
                let row = literal(m, args[1], &i32t)?;
                require(
                    row < u64::from(resource.shape / 16),
                    "constant buffer register offset",
                )?;
                function_result_fields(m, inst, 4, None)
            }
            60 | 62 => {
                require(args.len() == 10, "texture sample arity")?;
                let texture = self.resource_handle(args[0])?;
                let sampler = self.resource_handle(args[1])?;
                supported(
                    m.stage == Stage::Pixel
                        && texture.class == 0
                        && texture.shape == 2
                        && sampler.class == 3
                        && sampler.shape == 0,
                    "texture sampling binding",
                )?;
                for &arg in &args[2..4] {
                    ordinary(m, arg)?;
                    typed(m, arg, &float)?;
                }
                for &arg in &args[4..6] {
                    unused(m, arg, &float)?;
                }
                for &arg in &args[6..8] {
                    require(literal(m, arg, &i32t)? == 0, "texture sample offsets")?;
                }
                unused(m, args[8], &i32t)?;
                if opcode == 60 {
                    unused(m, args[9], &float)?;
                } else {
                    require(
                        literal(m, args[9], &float)? == 0,
                        "texture sample mip level",
                    )?;
                }
                function_result_fields(m, inst, 5, Some(Type::Float))
            }
            66 => {
                require(args.len() == 8, "textureLoad arity")?;
                let texture = self.resource_handle(args[0])?;
                supported(
                    m.stage == Stage::Pixel && texture.class == 0 && texture.shape == 2,
                    "texture load binding",
                )?;
                require(literal(m, args[1], &i32t)? == 0, "texture mip level")?;
                for &arg in &args[2..4] {
                    ordinary(m, arg)?;
                    typed(m, arg, &i32t)?;
                }
                unused(m, args[4], &i32t)?;
                for &arg in &args[5..7] {
                    require(literal(m, arg, &i32t)? == 0, "texture load offsets")?;
                }
                unused(m, args[7], &i32t)?;
                function_result_fields(m, inst, 5, Some(Type::Float))
            }
            67 => {
                require(args.len() == 9, "textureStore arity")?;
                let texture = self.resource_handle(args[0])?;
                supported(
                    m.stage == Stage::Compute && texture.class == 1 && texture.shape == 2,
                    "texture store binding",
                )?;
                for &arg in &args[1..3] {
                    typed(m, arg, &i32t)?;
                    ordinary(m, arg)?;
                }
                unused(m, args[3], &i32t)?;
                for &arg in &args[4..8] {
                    typed(m, arg, &float)?;
                    ordinary(m, arg)?;
                }
                require(literal(m, args[8], &i8t)? == 15, "texture store full mask")?;
                no_result(inst)
            }
            68 | 139 => {
                require(
                    args.len() == if opcode == 68 { 3 } else { 5 },
                    "bufferLoad arity",
                )?;
                let components = if opcode == 139 {
                    supported(m.shader_model.1 >= 2, "rawBufferLoad shader model")?;
                    let mask = literal(m, args[3], &i8t)?;
                    supported(
                        matches!(mask, 1 | 3 | 7 | 15) && literal(m, args[4], &i32t)? == 4,
                        "rawBufferLoad mask or alignment",
                    )?;
                    mask.count_ones()
                } else {
                    4
                };
                let resource = self.resource_handle(args[0])?;
                supported(
                    m.stage == Stage::Compute
                        && resource.class <= 1
                        && matches!(resource.shape, 11 | 12),
                    "buffer load binding",
                )?;
                typed(m, args[1], &i32t)?;
                ordinary(m, args[1])?;
                self.buffer_offset(resource, args[2], 4 * components)?;
                function_result_fields(m, inst, 5, Some(Type::Int(32)))
            }
            69 | 140 => {
                require(
                    args.len() == if opcode == 69 { 8 } else { 9 },
                    "bufferStore arity",
                )?;
                if opcode == 140 {
                    supported(m.shader_model.1 >= 2, "rawBufferStore shader model")?;
                    supported(literal(m, args[8], &i32t)? == 4, "rawBufferStore alignment")?;
                }
                let resource = self.resource_handle(args[0])?;
                supported(
                    m.stage == Stage::Compute
                        && resource.class == 1
                        && matches!(resource.shape, 11 | 12),
                    "buffer store binding",
                )?;
                typed(m, args[1], &i32t)?;
                ordinary(m, args[1])?;
                let mask = literal(m, args[7], &i8t)?;
                supported(
                    matches!(mask, 1 | 3 | 7 | 15),
                    "buffer store contiguous mask",
                )?;
                self.buffer_offset(resource, args[2], 4 * mask.count_ones())?;
                for (component, &arg) in args[3..7].iter().enumerate() {
                    if mask & (1 << component) != 0 {
                        typed(m, arg, &i32t)?;
                        ordinary(m, arg)?;
                    } else {
                        unused(m, arg, &i32t)?;
                    }
                }
                no_result(inst)
            }
            80 => {
                require(args.len() == 1, "barrier arity")?;
                supported(
                    m.stage == Stage::Compute && block == 0,
                    "barrier outside uniform entry block",
                )?;
                supported(
                    literal(m, args[0], &i32t)? == 9,
                    "threadgroup barrier flags",
                )?;
                no_result(inst)
            }
            82 => {
                require(args.len() == 1, "discard arity")?;
                supported(m.stage == Stage::Pixel, "discard outside pixel shader")?;
                typed(m, args[0], &boolt)?;
                ordinary(m, args[0])?;
                no_result(inst)
            }
            93..=96 => {
                supported(
                    m.stage == Stage::Compute,
                    "thread identity outside compute shader",
                )?;
                require(
                    args.len() == usize::from(opcode != 96),
                    "thread identity arity",
                )?;
                if opcode != 96 {
                    require(literal(m, args[0], &i32t)? < 3, "thread identity component")?;
                }
                result_type(m, inst, &i32t)
            }
            110..=114 | 117..=120 => {
                supported(
                    m.stage == Stage::Compute && block == 0,
                    "wave operation outside uniform entry block",
                )?;
                let total: u32 = m.threads.iter().product();
                supported(total.is_multiple_of(32), "partial wave threadgroup")?;
                match opcode {
                    110..=112 => {
                        require(args.is_empty(), "wave identity arity")?;
                        result_type(m, inst, if opcode == 110 { &boolt } else { &i32t })
                    }
                    113 | 114 => {
                        require(args.len() == 1, "wave predicate arity")?;
                        ordinary(m, args[0])?;
                        typed(m, args[0], &boolt)?;
                        result_type(m, inst, &boolt)
                    }
                    117 => {
                        require(args.len() == 2, "wave lane read arity")?;
                        typed(m, args[0], &i32t)?;
                        ordinary(m, args[0])?;
                        typed(m, args[1], &i32t)?;
                        ordinary(m, args[1])?;
                        result_type(m, inst, &i32t)
                    }
                    118 => {
                        require(args.len() == 1, "wave lane first arity")?;
                        ordinary(m, args[0])?;
                        typed(m, args[0], &i32t)?;
                        result_type(m, inst, &i32t)
                    }
                    119 => {
                        require(args.len() == 3, "wave arithmetic arity")?;
                        typed(m, args[0], &i32t)?;
                        ordinary(m, args[0])?;
                        supported(
                            literal(m, args[1], &i8t)? <= 3 && literal(m, args[2], &i8t)? <= 1,
                            "wave reduction mode",
                        )?;
                        result_type(m, inst, &i32t)
                    }
                    120 => {
                        require(args.len() == 2, "wave bit reduction arity")?;
                        typed(m, args[0], &i32t)?;
                        ordinary(m, args[0])?;
                        require(literal(m, args[1], &i8t)? <= 2, "wave bit reduction mode")?;
                        result_type(m, inst, &i32t)
                    }
                    _ => unreachable!(),
                }
            }
            _ => Err(unsupported("DXIL intrinsic opcode")),
        }
    }

    fn instruction(&self, block: usize, position: usize, inst: &Instruction) -> Result<(), Error> {
        let m = self.module;
        let ty = |id| m.value_type(id);
        let operand = |id| {
            self.use_at(id, block, position)?;
            ordinary(m, id)
        };
        match &inst.op {
            Op::Bin { opcode, lhs, rhs } => {
                operand(*lhs)?;
                operand(*rhs)?;
                let t = ty(*lhs)?;
                require(
                    ty(*rhs)? == t && result(m, inst)? == t,
                    "binary instruction type mismatch",
                )?;
                supported(
                    match t {
                        Type::Int(32) => matches!(opcode, 0..=12),
                        Type::Int(1) => matches!(opcode, 10..=12),
                        Type::Float => matches!(opcode, 0..=2 | 4 | 6),
                        _ => false,
                    },
                    "binary instruction opcode/type",
                )
            }
            Op::Cast { opcode, value } => {
                operand(*value)?;
                let src = ty(*value)?;
                let dst = result(m, inst)?;
                supported(
                    match (opcode, src, dst) {
                        (0, Type::Int(a), Type::Int(b)) => integer(src) && integer(dst) && a > b,
                        (1 | 2, Type::Int(a), Type::Int(b)) => {
                            integer(src) && integer(dst) && a < b
                        }
                        (3 | 4, Type::Float, Type::Int(32))
                        | (5 | 6, Type::Int(32), Type::Float)
                        | (11, Type::Int(32), Type::Float)
                        | (11, Type::Float, Type::Int(32)) => true,
                        _ => false,
                    },
                    "cast opcode/type",
                )
            }
            Op::Compare {
                predicate,
                lhs,
                rhs,
            } => {
                operand(*lhs)?;
                operand(*rhs)?;
                let t = ty(*lhs)?;
                require(ty(*rhs)? == t, "comparison operands")?;
                result_type(m, inst, &Type::Int(1))?;
                supported(
                    match t {
                        Type::Float => *predicate <= 15,
                        Type::Int(32) => (32..=41).contains(predicate),
                        Type::Int(1) => matches!(predicate, 32 | 33),
                        _ => false,
                    },
                    "comparison predicate/type",
                )
            }
            Op::Select { condition, yes, no } => {
                for id in [*condition, *yes, *no] {
                    operand(id)?;
                }
                typed(m, *condition, &Type::Int(1))?;
                let t = result(m, inst)?;
                supported(scalar(t), "select result profile")?;
                require(ty(*yes)? == t && ty(*no)? == t, "select type")
            }
            Op::Phi(edges) => {
                let t = result(m, inst)?;
                supported(scalar(t), "PHI result profile")?;
                let mut seen = BTreeSet::new();
                for &(value, pred) in edges {
                    require(
                        self.predecessors[block].contains(&pred) && seen.insert(pred),
                        "invalid or duplicate PHI predecessor",
                    )?;
                    self.use_at(value, pred, m.blocks[pred].instructions.len() - 1)?;
                    ordinary(m, value)?;
                    require(ty(value)? == t, "PHI edge type")?;
                }
                require(
                    !edges.is_empty() && seen == self.predecessors[block],
                    "missing PHI predecessor",
                )
            }
            Op::Extract { aggregate, indices } => {
                operand(*aggregate)?;
                supported(indices.len() == 1, "nested extractvalue")?;
                let Type::Struct(fields) = ty(*aggregate)? else {
                    return Err(invalid("extractvalue aggregate type"));
                };
                let field = *fields
                    .get(indices[0])
                    .ok_or(invalid("extractvalue field"))?;
                let definition =
                    self.definitions[*aggregate].ok_or(invalid("aggregate SSA definition"))?;
                let producer = &m.blocks[definition.block].instructions[definition.instruction].op;
                supported(
                    match producer {
                        Op::Call { opcode: 139, args } => {
                            indices[0] < 4
                                && literal(
                                    m,
                                    *args.get(3).ok_or(invalid("rawBufferLoad mask"))?,
                                    &Type::Int(8),
                                )? & (1 << indices[0])
                                    != 0
                        }
                        Op::Call {
                            opcode: 59 | 60 | 62 | 66 | 68,
                            ..
                        } => indices[0] < 4,
                        Op::Call { opcode: 102, .. } => indices[0] < 2,
                        _ => false,
                    },
                    "extractvalue component is not defined by a supported intrinsic",
                )?;
                let t = result(m, inst)?;
                require(&m.types[field] == t, "extractvalue result type")?;
                supported(scalar(t), "extractvalue component")
            }
            Op::Call { opcode, args } => {
                for &id in args {
                    self.use_at(id, block, position)?;
                }
                self.validate_call(block, inst, *opcode, args)
            }
            Op::Gep { pointer, indices } => {
                operand(*pointer)?;
                supported(
                    m.stage == Stage::Compute
                        && array_size(m, ty(*pointer)?).is_some()
                        && m.values[*pointer].kind == ValueKind::Global,
                    "GEP non-TGSM pointer",
                )?;
                require(indices.len() == 2, "TGSM GEP arity")?;
                require(
                    literal(m, indices[0], &Type::Int(32))? == 0,
                    "TGSM array base",
                )?;
                operand(indices[1])?;
                typed(m, indices[1], &Type::Int(32))?;
                require(
                    pointer_to_i32(m, result(m, inst)?),
                    "GEP result pointer type",
                )
            }
            Op::Load { pointer } => {
                operand(*pointer)?;
                supported(
                    m.stage == Stage::Compute
                        && pointer_to_i32(m, ty(*pointer)?)
                        && self.definitions[*pointer].is_some(),
                    "non-TGSM load",
                )?;
                result_type(m, inst, &Type::Int(32))
            }
            Op::Store { pointer, value } => {
                operand(*pointer)?;
                operand(*value)?;
                supported(
                    m.stage == Stage::Compute
                        && pointer_to_i32(m, ty(*pointer)?)
                        && self.definitions[*pointer].is_some(),
                    "non-TGSM store",
                )?;
                typed(m, *value, &Type::Int(32))?;
                no_result(inst)
            }
            Op::CondBranch { condition, .. } => {
                operand(*condition)?;
                typed(m, *condition, &Type::Int(1))?;
                no_result(inst)
            }
            Op::Switch { value, cases, .. } => {
                operand(*value)?;
                typed(m, *value, &Type::Int(32))?;
                let mut seen = BTreeSet::new();
                for &(case, _) in cases {
                    let value = literal(m, case, &Type::Int(32))?;
                    require(seen.insert(value), "duplicate switch case")?;
                }
                no_result(inst)
            }
            Op::Branch(_) | Op::Return => no_result(inst),
            Op::Unreachable => Err(unsupported("reachable LLVM unreachable")),
        }
    }
}

fn successors(op: &Op) -> Vec<usize> {
    match op {
        Op::Branch(to) => vec![*to],
        Op::CondBranch { yes, no, .. } => vec![*yes, *no],
        Op::Switch { default, cases, .. } => std::iter::once(*default)
            .chain(cases.iter().map(|&(_, to)| to))
            .collect(),
        _ => vec![],
    }
}

fn terminator(op: &Op) -> bool {
    matches!(
        op,
        Op::Return | Op::Unreachable | Op::Switch { .. } | Op::Branch(_) | Op::CondBranch { .. }
    )
}

fn effective_successors(m: &Module, op: &Op) -> Vec<usize> {
    match op {
        Op::CondBranch { condition, yes, no } => match m.constant_bits(*condition) {
            Ok(0) => vec![*no],
            Ok(_) => vec![*yes],
            Err(_) => successors(op),
        },
        Op::Switch {
            value,
            default,
            cases,
        } => match m.constant_bits(*value) {
            Ok(value) => vec![
                cases
                    .iter()
                    .find(|&&(id, _)| m.constant_bits(id) == Ok(value))
                    .map_or(*default, |&(_, to)| to),
            ],
            Err(_) => successors(op),
        },
        _ => successors(op),
    }
}

fn graph_walk(graph: &[Vec<usize>], starts: impl IntoIterator<Item = usize>) -> Vec<bool> {
    let mut seen = vec![false; graph.len()];
    let mut work: Vec<_> = starts.into_iter().collect();
    while let Some(node) = work.pop() {
        if !seen[node] {
            seen[node] = true;
            work.extend(graph[node].iter().copied());
        }
    }
    seen
}

fn signatures(signatures: &[Signature]) -> Result<(), Error> {
    supported(signatures.len() <= 16, "signature element count")?;
    let mut ids = BTreeSet::new();
    let mut rows = BTreeSet::new();
    for (index, sig) in signatures.iter().enumerate() {
        require(
            ids.insert(sig.id) && sig.id as usize == index && !sig.name.is_empty(),
            "duplicate or empty signature",
        )?;
        require(
            sig.start_row < 32 && rows.insert(sig.start_row),
            "signature register overlap",
        )?;
        let kind = if sig.name.eq_ignore_ascii_case("SV_Position") {
            3
        } else if sig.name.eq_ignore_ascii_case("SV_Target") {
            16
        } else {
            0
        };
        require(sig.semantic_kind == kind, "signature semantic kind")?;
        supported(
            matches!(sig.interpolation, 0 | 2 | 4) && (sig.interpolation != 4 || kind == 3),
            "signature interpolation profile",
        )?;
        supported(
            sig.rows == 1
                && (1..=4).contains(&sig.columns)
                && sig.component_type == 9
                && sig.semantic_index == 0
                && sig.start_column == 0,
            "signature shape",
        )?;
    }
    Ok(())
}

fn validate_layout(module: &Module) -> Result<(), Error> {
    supported(
        module.shader_model.0 == 6 && module.shader_model.1 <= 3,
        "shader model",
    )?;
    require(!module.entry.is_empty(), "entry name")?;
    require(
        module.dxil_version == (1, module.shader_model.1),
        "DXIL version mismatch",
    )?;
    supported(
        module.shader_flags & !crate::dxil::SUPPORTED_SHADER_FLAGS == 0,
        "shader flags",
    )?;
    if module.stage == Stage::Compute {
        let [x, y, z] = module.threads;
        supported(
            x > 0
                && x <= 1024
                && y > 0
                && y <= 1024
                && z > 0
                && z <= 64
                && u64::from(x) * u64::from(y) * u64::from(z) <= 1024,
            "compute group dimensions",
        )?;
        require(
            module.inputs.is_empty() && module.outputs.is_empty(),
            "compute signatures",
        )?;
    } else {
        require(module.threads == [1, 1, 1], "graphics compute dimensions")?;
    }
    signatures(&module.inputs)?;
    signatures(&module.outputs)?;
    let names = |s: &[Signature], expected: &[&str]| {
        s.len() == expected.len()
            && s.iter()
                .zip(expected)
                .all(|(actual, name)| actual.name.eq_ignore_ascii_case(name) && actual.columns == 4)
    };
    match module.stage {
        Stage::Vertex => supported(
            names(&module.inputs, &["POSITION"])
                && names(&module.outputs, &["SV_Position", "COLOR"]),
            "vertex signature binding profile",
        )?,
        Stage::Pixel => supported(
            names(&module.inputs, &["SV_Position", "COLOR"])
                && names(&module.outputs, &["SV_Target"]),
            "pixel signature binding profile",
        )?,
        Stage::Compute => {}
    }
    supported(module.resources.len() <= 9, "resource count")?;
    let mut ids = BTreeSet::new();
    let mut bindings = BTreeSet::new();
    for r in &module.resources {
        require(
            ids.insert((r.class, r.id)) && bindings.insert((r.class, r.space, r.binding)),
            "duplicate resource range or binding",
        )?;
        supported(r.space == 0 && r.count == 1, "resource binding profile")?;
        supported(
            match (module.stage, r.class, r.shape) {
                (Stage::Compute, 0 | 1, 11) => r.binding < 4 && r.stride.is_none(),
                (Stage::Compute, 0 | 1, 12) => {
                    r.binding < 4
                        && r.stride
                            .is_some_and(|n| n > 0 && n <= 2048 && n.is_multiple_of(4))
                }
                (Stage::Compute, 1, 2) => {
                    r.binding == 0
                        && r.component_type == Some(9)
                        && module.resources.len() == 1
                        && module.threads[1..] == [1, 1]
                }
                (Stage::Pixel, 0, 2) => r.binding == 0 && r.component_type == Some(9),
                (Stage::Pixel, 3, 0) => r.binding == 0,
                (Stage::Compute, 2, bytes) => {
                    r.binding == 0 && bytes > 0 && bytes <= 65536 && bytes.is_multiple_of(16)
                }
                (Stage::Vertex, 2, bytes) => {
                    r.binding == 0 && bytes > 0 && bytes <= 48 && bytes.is_multiple_of(16)
                }
                _ => false,
            },
            "resource class/shape/binding profile",
        )?;
    }
    Ok(())
}

// By-value aggregate recursion cannot be represented by LLVM storage. Pointer
// indirection does not contribute to this graph and may reference its own
// enclosing structure. Bound depth before descending to keep stack use finite.
fn type_depth(
    types: &[Type],
    id: usize,
    visiting: &mut [bool],
    depths: &mut [Option<usize>],
    level: usize,
) -> Result<usize, Error> {
    if level > 32 {
        return Err(Error::Limit("aggregate type depth"));
    }
    if visiting[id] {
        return Err(invalid("recursive by-value aggregate type"));
    }
    if let Some(depth) = depths[id] {
        return Ok(depth);
    }
    visiting[id] = true;
    let members: &[usize] = match &types[id] {
        Type::Struct(fields) => fields,
        Type::Array { element, .. } | Type::Vector { element, .. } => std::slice::from_ref(element),
        _ => &[],
    };
    let mut depth = 1;
    for &member in members {
        depth = depth.max(1 + type_depth(types, member, visiting, depths, level + 1)?);
    }
    if depth > 32 {
        return Err(Error::Limit("aggregate type depth"));
    }
    visiting[id] = false;
    depths[id] = Some(depth);
    Ok(depth)
}

fn validate_types(module: &Module) -> Result<(), Error> {
    supported(
        module.types.len() <= 4096 && module.values.len() <= 16384,
        "LLVM table size",
    )?;
    let count = module.types.len();
    let mut type_refs = 0usize;
    for t in &module.types {
        let check = |i: usize| require(i < count, "type reference");
        match t {
            Type::Pointer { pointee, .. } => check(*pointee)?,
            Type::Array { element, count } => {
                check(*element)?;
                if *count > 1_048_576 {
                    return Err(Error::Limit("array type length"));
                }
            }
            Type::Vector { element, count } => {
                check(*element)?;
                require(
                    *count > 0
                        && matches!(
                            module.types[*element],
                            Type::Int(_)
                                | Type::Float
                                | Type::Half
                                | Type::Double
                                | Type::Pointer { .. }
                        ),
                    "vector element type or length",
                )?;
                if *count > 1024 {
                    return Err(Error::Limit("vector type length"));
                }
            }
            Type::Struct(fields) => {
                if fields.len() > 1024 {
                    return Err(Error::Limit("structure type field count"));
                }
                type_refs += fields.len();
                for &field in fields {
                    check(field)?;
                }
            }
            Type::Function { result, parameters } => {
                if parameters.len() > 1024 {
                    return Err(Error::Limit("function parameter count"));
                }
                type_refs += parameters.len() + 1;
                check(*result)?;
                for &p in parameters {
                    check(p)?;
                }
            }
            Type::Int(bits) => require((1..=64).contains(bits), "integer type width")?,
            _ => {}
        }
        if type_refs > 32768 {
            return Err(Error::Limit("aggregate type references"));
        }
    }
    let mut visiting = vec![false; count];
    let mut depths = vec![None; count];
    for id in 0..count {
        type_depth(&module.types, id, &mut visiting, &mut depths, 1)?;
    }
    let mut globals = 0;
    let mut names = BTreeSet::new();
    for value in &module.values {
        let ty = module.types.get(value.ty).ok_or(invalid("value type"))?;
        match &value.kind {
            ValueKind::Global => {
                globals += 1;
                supported(
                    module.stage == Stage::Compute
                        && array_size(module, ty).is_some_and(|n| n > 0 && n <= 8192),
                    "TGSM global profile",
                )?;
            }
            ValueKind::ResourceGlobal => {
                supported(
                    matches!(
                        ty,
                        Type::Pointer {
                            address_space: 1,
                            ..
                        }
                    ),
                    "resource global pointer",
                )?;
            }
            ValueKind::Function(name) => {
                require(
                    !name.is_empty() && names.insert(name),
                    "duplicate or empty function name",
                )?;
                require(
                    matches!(ty,Type::Pointer{pointee,address_space:0} if matches!(module.types[*pointee],Type::Function{..})),
                    "function type",
                )?;
            }
            ValueKind::Argument => return Err(unsupported("entry function argument")),
            ValueKind::Constant(Constant::Bits(bits)) => {
                let width = match ty {
                    Type::Int(n) => *n,
                    Type::Float => 32,
                    Type::Double => 64,
                    Type::Half => 16,
                    _ => return Err(invalid("scalar constant type")),
                };
                require(
                    width == 64 || *bits < (1u64 << width),
                    "scalar constant width",
                )?;
            }
            ValueKind::Constant(
                Constant::Aggregate(_) | Constant::Data(_) | Constant::Cast { .. },
            ) => {
                return Err(unsupported("aggregate constant execution"));
            }
            ValueKind::Constant(Constant::Undef | Constant::Null) | ValueKind::Instruction => {}
        }
    }
    supported(globals <= 1, "multiple TGSM arrays")?;
    Ok(())
}

/// Validate typed instructions, SSA definitions and edges, and resource and
/// synchronization rules before either execution backend consumes the module.
pub fn validate(module: &Module) -> Result<(), Error> {
    validate_layout(module)?;
    validate_types(module)?;
    let count = module.blocks.len();
    supported((1..=512).contains(&count), "basic block count")?;
    let mut definitions = vec![None; module.values.len()];
    let mut predecessors = vec![BTreeSet::new(); count];
    let mut edges = vec![Vec::new(); count];
    let mut effective = vec![Vec::new(); count];
    let mut returns = Vec::new();
    let mut instruction_count = 0usize;
    for (block, body) in module.blocks.iter().enumerate() {
        require(!body.instructions.is_empty(), "empty basic block")?;
        let mut past_phi = false;
        for (position, inst) in body.instructions.iter().enumerate() {
            instruction_count += 1;
            supported(instruction_count <= 16384, "instruction count")?;
            require(
                terminator(&inst.op) == (position + 1 == body.instructions.len()),
                "block terminator position",
            )?;
            // The execution profile uses unique CFG predecessors. Limit
            // variable operand lists before collecting or comparing them.
            match &inst.op {
                Op::Phi(edges) if edges.len() > count => {
                    return Err(Error::Limit("PHI predecessor count"));
                }
                Op::Switch { cases, .. } if cases.len() >= count => {
                    return Err(Error::Limit("switch successor count"));
                }
                Op::Call { args, .. } if args.len() > 10 => {
                    return Err(Error::Limit("intrinsic operand count"));
                }
                Op::Gep { indices, .. } | Op::Extract { indices, .. } if indices.len() > 2 => {
                    return Err(Error::Limit("aggregate index count"));
                }
                _ => {}
            }
            if matches!(inst.op, Op::Phi(_)) {
                require(!past_phi, "PHI after non-PHI instruction")?;
            } else {
                past_phi = true;
            }
            if let Some(id) = inst.result {
                require(
                    matches!(
                        module.values.get(id).map(|v| &v.kind),
                        Some(ValueKind::Instruction)
                    ),
                    "SSA definition kind",
                )?;
                require(
                    definitions[id]
                        .replace(Definition {
                            block,
                            instruction: position,
                        })
                        .is_none(),
                    "duplicate SSA definition",
                )?;
            }
        }
        let tail = &body.instructions.last().unwrap().op;
        edges[block] = successors(tail);
        for &successor in &edges[block] {
            require(successor < count, "branch target")?;
            supported(
                predecessors[successor].insert(block),
                "multiple CFG edges from one predecessor",
            )?;
        }
        effective[block] = effective_successors(module, tail);
        if matches!(tail, Op::Return) {
            returns.push(block);
        }
    }
    require(predecessors[0].is_empty(), "entry block predecessor")?;
    require(
        module
            .values
            .iter()
            .zip(&definitions)
            .all(|(v, d)| v.kind != ValueKind::Instruction || d.is_some()),
        "missing SSA definition",
    )?;
    require(
        graph_walk(&edges, [0]).iter().all(|&x| x),
        "unreachable basic block",
    )?;
    let mut reverse = vec![vec![]; count];
    for (pred, targets) in effective.iter().enumerate() {
        for &target in targets {
            reverse[target].push(pred);
        }
    }
    let exits = graph_walk(&reverse, returns);
    require(
        graph_walk(&effective, [0])
            .iter()
            .zip(exits)
            .all(|(&seen, exit)| !seen || exit),
        "reachable block cannot reach return",
    )?;

    let mut dominators = vec![vec![true; count]; count];
    dominators[0].fill(false);
    dominators[0][0] = true;
    loop {
        let mut changed = false;
        for block in 1..count {
            let mut set = vec![true; count];
            for &pred in &predecessors[block] {
                for (candidate, &member) in set.iter_mut().zip(&dominators[pred]) {
                    *candidate &= member;
                }
            }
            set[block] = true;
            if set != dominators[block] {
                dominators[block] = set;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let analysis = Analysis {
        module,
        definitions,
        predecessors,
        dominators,
    };
    for (block, body) in module.blocks.iter().enumerate() {
        for (position, inst) in body.instructions.iter().enumerate() {
            analysis.instruction(block, position, inst)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxil::{BasicBlock, Value};

    fn instruction(result: Option<usize>, op: Op) -> Instruction {
        Instruction { result, op }
    }

    fn block(instructions: Vec<Instruction>) -> BasicBlock {
        BasicBlock { instructions }
    }

    fn loop_module() -> Module {
        // %0 = constant 0, %1 = constant 1, %2 = constant 2.
        // %3 is a loop PHI with one backedge to a forward definition.
        // %4 = add %3, 1; %5 = icmp eq %4, 2.
        Module {
            stage: Stage::Compute,
            shader_model: (6, 0),
            dxil_version: (1, 0),
            shader_flags: 0,
            metadata: Default::default(),
            target_triple: "dxil-ms-dx".into(),
            data_layout: String::new(),
            type_names: Default::default(),
            value_names: Default::default(),
            block_names: Default::default(),
            entry: "main".into(),
            threads: [32, 1, 1],
            types: vec![Type::Int(32), Type::Int(1)],
            values: vec![
                Value {
                    ty: 0,
                    kind: ValueKind::Constant(Constant::Bits(0)),
                },
                Value {
                    ty: 0,
                    kind: ValueKind::Constant(Constant::Bits(1)),
                },
                Value {
                    ty: 0,
                    kind: ValueKind::Constant(Constant::Bits(2)),
                },
                Value {
                    ty: 0,
                    kind: ValueKind::Instruction,
                },
                Value {
                    ty: 0,
                    kind: ValueKind::Instruction,
                },
                Value {
                    ty: 1,
                    kind: ValueKind::Instruction,
                },
            ],
            blocks: vec![
                block(vec![instruction(None, Op::Branch(1))]),
                block(vec![
                    instruction(Some(3), Op::Phi(vec![(0, 0), (4, 1)])),
                    instruction(
                        Some(4),
                        Op::Bin {
                            opcode: 0,
                            lhs: 3,
                            rhs: 1,
                        },
                    ),
                    instruction(
                        Some(5),
                        Op::Compare {
                            predicate: 32,
                            lhs: 4,
                            rhs: 2,
                        },
                    ),
                    instruction(
                        None,
                        Op::CondBranch {
                            condition: 5,
                            yes: 2,
                            no: 1,
                        },
                    ),
                ]),
                block(vec![instruction(None, Op::Return)]),
            ],
            resources: vec![],
            inputs: vec![],
            outputs: vec![],
        }
    }

    #[test]
    fn phi_backedge_is_valid_but_each_predecessor_must_be_unique() {
        let mut module = loop_module();
        assert!(validate(&module).is_ok());
        module.blocks[1].instructions[0].op = Op::Phi(vec![(0, 0), (4, 0)]);
        assert!(validate(&module).is_err());
        module.blocks[1].instructions[0].op = Op::Phi(vec![(0, 0)]);
        assert!(validate(&module).is_err());
    }

    #[test]
    fn rejects_ordinary_forward_use_and_nondominating_phi_value() {
        let mut module = loop_module();
        module.blocks[1].instructions[1].op = Op::Bin {
            opcode: 0,
            lhs: 4,
            rhs: 1,
        };
        assert!(validate(&module).is_err());
        let mut module = loop_module();
        module.blocks[1].instructions[0].op = Op::Phi(vec![(4, 0), (4, 1)]);
        assert!(validate(&module).is_err());
    }

    #[test]
    fn rejects_unreachable_blocks_and_constant_endless_loop() {
        let mut module = loop_module();
        module
            .blocks
            .push(block(vec![instruction(None, Op::Return)]));
        assert!(validate(&module).is_err());
        let mut module = loop_module();
        module.values.push(Value {
            ty: 1,
            kind: ValueKind::Constant(Constant::Bits(0)),
        });
        module.blocks[1].instructions[3].op = Op::CondBranch {
            condition: 6,
            yes: 2,
            no: 1,
        };
        assert!(validate(&module).is_err());
    }

    #[test]
    fn rejects_invalid_type_and_intrinsic_signature() {
        let mut module = loop_module();
        module.values[5].ty = 0;
        assert!(validate(&module).is_err());
        let mut module = loop_module();
        module.blocks[1].instructions[2].op = Op::Call {
            opcode: 110,
            args: vec![1],
        };
        assert!(validate(&module).is_err());
        assert!(validate_name(110, "dx.op.waveGetLaneIndex").is_err());
        assert!(validate_name(111, "dx.op.waveGetLaneIndex").is_ok());
    }

    #[test]
    fn extreme_group_geometry_fails_without_overflow() {
        let mut module = loop_module();
        module.threads = [u32::MAX, u32::MAX, u32::MAX];
        assert!(validate(&module).is_err());
    }

    #[test]
    fn native_resource_binding_and_structured_stride_limits() {
        let mut module = loop_module();
        module.resources.push(Resource {
            class: 0,
            id: 0,
            space: 0,
            binding: 3,
            count: 1,
            shape: 12,
            stride: Some(16),
            component_type: None,
        });
        assert!(validate(&module).is_ok());
        module.resources[0].binding = 4;
        assert!(validate(&module).is_err());
        module.resources[0].binding = 0;
        module.resources[0].stride = Some(3);
        assert!(validate(&module).is_err());
        module.resources[0].stride = Some(16);
        module.resources[0].count = 2;
        assert!(validate(&module).is_err());
    }

    #[test]
    fn structured_offset_requires_alignment_and_access_span() {
        let mut module = loop_module();
        // A valid structured offset of 12, and a misaligned offset of 1.
        module.values[0].kind = ValueKind::Constant(Constant::Bits(12));
        let resource = Resource {
            class: 0,
            id: 0,
            space: 0,
            binding: 0,
            count: 1,
            shape: 12,
            stride: Some(16),
            component_type: None,
        };
        let analysis = Analysis {
            module: &module,
            definitions: vec![],
            predecessors: vec![],
            dominators: vec![],
        };
        assert!(analysis.buffer_offset(&resource, 0, 4).is_ok());
        assert!(analysis.buffer_offset(&resource, 0, 8).is_err());
        assert!(analysis.buffer_offset(&resource, 1, 4).is_err());
        // Dynamic offset remains checked at execution time by the backends.
        assert!(analysis.buffer_offset(&resource, 3, 8).is_ok());
    }

    #[test]
    fn rejects_multiple_edges_from_same_predecessor() {
        let mut module = loop_module();
        module.values.push(Value {
            ty: 1,
            kind: ValueKind::Constant(Constant::Bits(1)),
        });
        // The PHI in block 1 has one incoming entry for block 0 but two
        // syntactic edges from that predecessor. This profile rejects the
        // repeated edges, even when their values would be identical.
        module.blocks[0].instructions[0].op = Op::CondBranch {
            condition: 6,
            yes: 1,
            no: 1,
        };
        assert_eq!(
            validate(&module),
            Err(unsupported("multiple CFG edges from one predecessor"))
        );
        module.blocks[0].instructions[0].op = Op::Switch {
            value: 0,
            default: 1,
            cases: vec![(1, 1)],
        };
        assert_eq!(
            validate(&module),
            Err(unsupported("multiple CFG edges from one predecessor"))
        );
    }

    #[test]
    fn rejects_recursive_aggregate_and_excessive_type_nesting() {
        let mut module = loop_module();
        let id = module.types.len();
        // A direct vector cycle also used to risk recursive type-name
        // generation. The type graph rejects malformed vectors outright.
        module.types.push(Type::Vector {
            element: id,
            count: 4,
        });
        assert!(validate(&module).is_err());
        module.types[id] = Type::Struct(vec![id]);
        assert!(validate(&module).is_err());
        module.types[id] = Type::Pointer {
            pointee: id + 1,
            address_space: 0,
        };
        module.types.push(Type::Struct(vec![id]));
        assert!(validate(&module).is_ok());

        let mut module = loop_module();
        for _ in 0..33 {
            let element = module.types.len() - 1;
            module.types.push(Type::Array { element, count: 1 });
        }
        assert!(matches!(
            validate(&module),
            Err(Error::Limit("aggregate type depth"))
        ));
    }

    #[test]
    fn rejects_recursive_aggregate_constant_and_oversized_operand_list() {
        let mut module = loop_module();
        let ty = module.types.len();
        module.types.push(Type::Struct(vec![0]));
        let id = module.values.len();
        module.values.push(Value {
            ty,
            kind: ValueKind::Constant(Constant::Aggregate(vec![id])),
        });
        assert!(validate(&module).is_err());
        let mut module = loop_module();
        module.blocks[1].instructions[0].op = Op::Phi(vec![(0, 0); 1024]);
        assert!(matches!(
            validate(&module),
            Err(Error::Limit("PHI predecessor count"))
        ));
    }
}
