// SPDX-License-Identifier: GPL-3.0-or-later
//! Validate the bounded scalar DXIL execution profile against the decoded IR.
//! The accepted subset is deliberately narrower than the DXIL specification.

use crate::{
    Error,
    dxil::{
        Constant, Instruction, MeshOutputTopology, Module, Op, Resource, Signature, Stage, Type,
        ValueKind,
    },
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
        78 => &["dx.op.atomicBinOp.i32", "dx.op.atomicBinOp.i64"],
        163 => &["dx.op.dot4AddI8Packed.i32"],
        164 => &["dx.op.dot4AddU8Packed.i32"],
        165 => &["dx.op.waveMatch.i32"],
        166 => &["dx.op.waveMultiPrefixOp.i32"],
        168 => &["dx.op.setMeshOutputCounts"],
        169 => &["dx.op.emitIndices"],
        170 => &["dx.op.getMeshPayload"],
        171 => &["dx.op.storeVertexOutput.f32", "dx.op.storeVertexOutput.i32"],
        172 => &[
            "dx.op.storePrimitiveOutput.f32",
            "dx.op.storePrimitiveOutput.i32",
        ],
        173 => &["dx.op.dispatchMesh"],
        178 => &["dx.op.allocateRayQuery"],
        179 => &["dx.op.rayQuery_TraceRayInline"],
        180 => &["dx.op.rayQuery_Proceed"],
        181 => &["dx.op.rayQuery_Abort"],
        182 => &["dx.op.rayQuery_CommitNonOpaqueTriangleHit"],
        184 => &["dx.op.rayQuery_CommittedStatus"],
        185 => &["dx.op.rayQuery_CandidateType"],
        194 => &["dx.op.rayQuery_CommittedTriangleBarycentrics"],
        195 => &["dx.op.rayQuery_RayFlags"],
        196 => &["dx.op.rayQuery_WorldRayOrigin"],
        197 => &["dx.op.rayQuery_WorldRayDirection"],
        198 => &["dx.op.rayQuery_RayTMin"],
        200 => &["dx.op.rayQuery_CommittedRayT"],
        207 => &["dx.op.rayQuery_CommittedInstanceIndex"],
        210 => &["dx.op.rayQuery_CommittedPrimitiveIndex"],
        216 => &["dx.op.annotateHandle"],
        218 => &["dx.op.createHandleFromHeap"],
        _ => return Err(unsupported("DXIL intrinsic opcode")),
    };
    if matches!(opcode, 170 | 173) {
        require(
            name.starts_with(names[0])
                && name.len() > names[0].len()
                && name.as_bytes()[names[0].len()] == b'.',
            "DXIL opcode/function name mismatch",
        )
    } else {
        require(names.contains(&name), "DXIL opcode/function name mismatch")
    }
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::Int(1 | 8 | 32 | 64) | Type::Float | Type::Double)
}

fn integer(ty: &Type) -> bool {
    matches!(ty, Type::Int(1 | 8 | 32 | 64))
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeapProps {
    class: u32,
    shape: u32,
    stride: Option<u32>,
    component_type: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandleResolution {
    Static { resource_index: usize },
    UnannotatedHeap { sampler: bool },
    Heap { sampler: bool, props: HeapProps },
}

fn aggregate_words(module: &Module, id: usize) -> Result<Vec<u32>, Error> {
    let ValueKind::Constant(Constant::Aggregate(fields)) = &module.values[id].kind else {
        return Err(invalid("resource properties constant"));
    };
    fields
        .iter()
        .map(|&field| {
            typed(module, field, &Type::Int(32))?;
            u32::try_from(module.constant_bits(field)?)
                .map_err(|_| invalid("resource property word"))
        })
        .collect()
}

fn heap_props(module: &Module, id: usize) -> Result<HeapProps, Error> {
    let words = aggregate_words(module, id)?;
    require(words.len() == 2, "resource properties word count")?;
    let [raw0, raw1] = [words[0], words[1]];
    let kind = raw0 & 0xff;
    let is_uav = raw0 & (1 << 12) != 0;
    let component_type = raw1 & 0xff;
    let props = match kind {
        // Texture2D: class SRV/UAV, shape 2, component type in the low byte.
        2 if !is_uav => HeapProps {
            class: 0,
            shape: 2,
            stride: None,
            component_type: Some(component_type),
        },
        2 => HeapProps {
            class: 1,
            shape: 2,
            stride: None,
            component_type: Some(component_type),
        },
        // RawBuffer and StructuredBuffer.
        11 | 12 => HeapProps {
            class: u32::from(is_uav),
            shape: kind,
            stride: (kind == 12).then_some(raw1),
            component_type: None,
        },
        // CBuffer and Sampler.
        13 if !is_uav => HeapProps {
            class: 2,
            shape: raw1,
            stride: None,
            component_type: None,
        },
        14 if !is_uav => HeapProps {
            class: 3,
            shape: 0,
            stride: None,
            component_type: None,
        },
        _ => return Err(unsupported("annotated heap resource kind")),
    };
    if props.shape == 12 {
        require(
            props
                .stride
                .is_some_and(|n| n > 0 && n <= 2048 && n.is_multiple_of(4)),
            "annotated structured stride",
        )?;
    }
    if props.shape == 2 {
        require(
            props.component_type == Some(9),
            "annotated texture component type",
        )?;
    }
    if props.class == 2 {
        require(
            props.shape > 0 && props.shape <= 65536 && props.shape.is_multiple_of(16),
            "annotated cbuffer size",
        )?;
    }
    Ok(props)
}

fn type_words(module: &Module, ty: usize, depth: usize) -> Result<usize, Error> {
    if depth > 32 {
        return Err(Error::Limit("payload type depth"));
    }
    match module.types.get(ty).ok_or(invalid("payload type"))? {
        Type::Int(32) | Type::Float => Ok(1),
        Type::Array { element, count } => {
            let element = type_words(module, *element, depth + 1)?;
            element
                .checked_mul(*count as usize)
                .ok_or(Error::Limit("payload type size"))
        }
        Type::Struct(fields) => fields.iter().try_fold(0usize, |total, &field| {
            total
                .checked_add(type_words(module, field, depth + 1)?)
                .ok_or(Error::Limit("payload type size"))
        }),
        _ => Err(unsupported("payload type profile")),
    }
}

fn payload_pointer(module: &Module, ty: &Type) -> Result<usize, Error> {
    let Type::Pointer {
        pointee,
        address_space: 3,
    } = ty
    else {
        return Err(unsupported("payload pointer type"));
    };
    if !matches!(module.types.get(*pointee), Some(Type::Struct(_))) {
        return Err(unsupported("payload structure type"));
    }
    let bytes = type_words(module, *pointee, 0)?
        .checked_mul(4)
        .ok_or(Error::Limit("payload size"))?;
    if bytes == 0 || bytes > 16 * 1024 {
        return Err(Error::Limit("payload bytes"));
    }
    Ok(bytes)
}

fn mesh_count(module: &Module, opcode: u32) -> usize {
    module
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction.op, Op::Call { opcode: op, .. } if op == opcode))
        .count()
}

fn intrinsic_position(module: &Module, opcode: u32) -> Option<(usize, usize)> {
    for (block, body) in module.blocks.iter().enumerate() {
        for (position, instruction) in body.instructions.iter().enumerate() {
            if matches!(instruction.op, Op::Call { opcode: op, .. } if op == opcode) {
                return Some((block, position));
            }
        }
    }
    None
}

fn shared_word_pointer(module: &Module, ty: &Type) -> bool {
    matches!(ty, Type::Pointer{pointee,address_space:3}
        if matches!(module.types.get(*pointee), Some(Type::Int(32) | Type::Float)))
}

fn shared_object(module: &Module, ty: &Type) -> bool {
    let Type::Pointer {
        pointee,
        address_space: 3,
    } = ty
    else {
        return false;
    };
    type_words(module, *pointee, 0).is_ok_and(|words| words > 0 && words <= 8192)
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

fn static_index_below(
    module: &Module,
    id: usize,
    bound: u32,
    what: &'static str,
) -> Result<(), Error> {
    if let Ok(value) = module.constant_bits(id) {
        require(value < u64::from(bound), what)?;
    }
    Ok(())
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

    fn handle_resolution(&self, id: usize) -> Result<HandleResolution, Error> {
        require(
            handle(self.module, self.module.value_type(id)?),
            "handle type",
        )?;
        let definition = self.definitions[id].ok_or(invalid("resource handle definition"))?;
        let Op::Call { opcode, args } =
            &self.module.blocks[definition.block].instructions[definition.instruction].op
        else {
            return Err(unsupported("computed resource handle"));
        };
        match *opcode {
            57 => {
                require(args.len() == 4, "createHandle arity")?;
                let class = literal(self.module, args[0], &Type::Int(8))?;
                let range_id = literal(self.module, args[1], &Type::Int(32))?;
                let resource_index = self
                    .module
                    .resources
                    .iter()
                    .position(|r| u64::from(r.class) == class && u64::from(r.id) == range_id)
                    .ok_or(invalid("unknown resource handle"))?;
                Ok(HandleResolution::Static { resource_index })
            }
            216 => {
                require(args.len() == 2, "annotateHandle arity")?;
                let inner = self.handle_resolution(args[0])?;
                let HandleResolution::UnannotatedHeap { sampler } = inner else {
                    return Err(unsupported("annotateHandle input"));
                };
                let props = heap_props(self.module, args[1])?;
                require((props.class == 3) == sampler, "annotateHandle heap class")?;
                Ok(HandleResolution::Heap { sampler, props })
            }
            218 => {
                require(args.len() == 3, "createHandleFromHeap arity")?;
                let sampler = literal(self.module, args[1], &Type::Int(1))? != 0;
                Ok(HandleResolution::UnannotatedHeap { sampler })
            }
            _ => Err(unsupported("unannotated heap resource handle")),
        }
    }

    fn resource_handle_info(
        &self,
        id: usize,
    ) -> Result<(u32, u32, Option<u32>, Option<u32>), Error> {
        match self.handle_resolution(id)? {
            HandleResolution::Static { resource_index } => {
                let r = &self.module.resources[resource_index];
                Ok((r.class, r.shape, r.stride, r.component_type))
            }
            HandleResolution::Heap { props, .. } => {
                Ok((props.class, props.shape, props.stride, props.component_type))
            }
            HandleResolution::UnannotatedHeap { .. } => {
                Err(unsupported("unannotated heap resource handle"))
            }
        }
    }

    fn resource_handle(&self, id: usize) -> Result<&Resource, Error> {
        match self.handle_resolution(id)? {
            HandleResolution::Static { resource_index } => {
                Ok(&self.module.resources[resource_index])
            }
            HandleResolution::Heap { .. } | HandleResolution::UnannotatedHeap { .. } => {
                Err(unsupported("heap descriptor in legacy resource profile"))
            }
        }
    }

    #[cfg(test)]
    fn buffer_offset(
        &self,
        resource: &Resource,
        id: usize,
        access_bytes: u32,
    ) -> Result<(), Error> {
        self.buffer_offset_shape(id, access_bytes, resource.shape, resource.stride)
    }

    fn buffer_offset_shape(
        &self,
        id: usize,
        access_bytes: u32,
        shape: u32,
        stride: Option<u32>,
    ) -> Result<(), Error> {
        if shape == 11 {
            return unused(self.module, id, &Type::Int(32));
        }
        let stride = stride.ok_or(invalid("structured buffer stride"))?;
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
                let (class, shape, _, _) = self.resource_handle_info(args[0])?;
                require(class == 2, "constant buffer resource")?;
                let row = literal(m, args[1], &i32t)?;
                require(
                    row < u64::from(shape / 16),
                    "constant buffer register offset",
                )?;
                function_result_fields(m, inst, 4, None)
            }
            60 | 62 => {
                require(args.len() == 10, "texture sample arity")?;
                let texture = self.resource_handle_info(args[0])?;
                let sampler = self.resource_handle_info(args[1])?;
                supported(
                    m.stage == Stage::Pixel
                        && texture.0 == 0
                        && texture.1 == 2
                        && sampler.0 == 3
                        && sampler.1 == 0,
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
                let texture = self.resource_handle_info(args[0])?;
                supported(
                    m.stage == Stage::Pixel && texture.0 == 0 && texture.1 == 2,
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
                let texture = self.resource_handle_info(args[0])?;
                supported(
                    m.stage == Stage::Compute && texture.0 == 1 && texture.1 == 2,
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
                let (class, shape, stride, _) = self.resource_handle_info(args[0])?;
                supported(
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh)
                        && class <= 1
                        && matches!(shape, 11 | 12),
                    "buffer load binding",
                )?;
                typed(m, args[1], &i32t)?;
                ordinary(m, args[1])?;
                self.buffer_offset_shape(args[2], 4 * components, shape, stride)?;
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
                let (class, shape, stride, _) = self.resource_handle_info(args[0])?;
                supported(
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh)
                        && class == 1
                        && matches!(shape, 11 | 12),
                    "buffer store binding",
                )?;
                typed(m, args[1], &i32t)?;
                ordinary(m, args[1])?;
                let mask = literal(m, args[7], &i8t)?;
                supported(
                    matches!(mask, 1 | 3 | 7 | 15),
                    "buffer store contiguous mask",
                )?;
                self.buffer_offset_shape(args[2], 4 * mask.count_ones(), shape, stride)?;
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
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh)
                        && block == 0,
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
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh),
                    "thread identity outside threadgroup shader",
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
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh)
                        && block == 0,
                    "wave operation outside uniform entry block",
                )?;
                let total: u64 = m.threads.iter().map(|&n| u64::from(n)).product();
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
            78 => {
                require(args.len() == 6, "atomicBinOp arity")?;
                let (class, shape, stride, _) = self.resource_handle_info(args[0])?;
                supported(
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh)
                        && class == 1
                        && matches!(shape, 11 | 12),
                    "atomic buffer binding",
                )?;
                require(literal(m, args[1], &i32t)? <= 8, "atomic operation")?;
                let result_ty = result(m, inst)?;
                supported(
                    matches!(result_ty, Type::Int(32 | 64)),
                    "atomic integer width",
                )?;
                if *result_ty == Type::Int(64) {
                    supported(m.shader_model.1 >= 6, "64-bit atomic shader model")?;
                    require(m.shader_flags & (1 << 20) != 0, "missing Int64 shader flag")?;
                }
                for &arg in &args[2..5] {
                    typed(m, arg, &i32t)?;
                }
                ordinary(m, args[2])?;
                // The bounded profile uses byte offsets for raw buffers and
                // (element index, byte offset) for structured buffers. offset2 is undef.
                if shape == 11 {
                    unused(m, args[3], &i32t)?;
                } else {
                    ordinary(m, args[3])?;
                    if let Some(stride) = stride {
                        let width = if *result_ty == Type::Int(64) { 8 } else { 4 };
                        require(width <= stride, "atomic structured access width")?;
                    }
                }
                unused(m, args[4], &i32t)?;
                typed(m, args[5], result_ty)?;
                ordinary(m, args[5])?;
                Ok(())
            }
            163 | 164 => {
                supported(m.shader_model.1 >= 6, "dot4Add shader model")?;
                require(args.len() == 3, "dot4Add arity")?;
                for &arg in args {
                    typed(m, arg, &i32t)?;
                    ordinary(m, arg)?;
                }
                result_type(m, inst, &i32t)
            }
            165 => {
                supported(m.shader_model.1 >= 5, "waveMatch shader model")?;
                supported(block == 0, "waveMatch outside uniform entry block")?;
                require(args.len() == 1, "waveMatch arity")?;
                typed(m, args[0], &i32t)?;
                ordinary(m, args[0])?;
                match result(m, inst)? {
                    Type::Vector { element, count: 4 } if m.types[*element] == i32t => Ok(()),
                    _ => Err(invalid("waveMatch result type")),
                }
            }
            166 => {
                supported(m.shader_model.1 >= 5, "waveMultiPrefixOp shader model")?;
                supported(block == 0, "waveMultiPrefixOp outside uniform entry block")?;
                require(args.len() == 7, "waveMultiPrefixOp arity")?;
                for &arg in &args[..5] {
                    typed(m, arg, &i32t)?;
                    ordinary(m, arg)?;
                }
                require(
                    literal(m, args[5], &i8t)? <= 4,
                    "wave multi-prefix operation",
                )?;
                require(
                    literal(m, args[6], &i8t)? <= 1,
                    "wave multi-prefix signedness",
                )?;
                result_type(m, inst, &i32t)
            }
            168 => {
                supported(
                    m.stage == Stage::Mesh,
                    "setMeshOutputCounts outside mesh shader",
                )?;
                require(args.len() == 2, "setMeshOutputCounts arity")?;
                for &arg in args {
                    typed(m, arg, &i32t)?;
                    ordinary(m, arg)?;
                }
                no_result(inst)
            }
            169 => {
                supported(m.stage == Stage::Mesh, "emitIndices outside mesh shader")?;
                require(args.len() == 4, "emitIndices arity")?;
                for &arg in args {
                    typed(m, arg, &i32t)?;
                    ordinary(m, arg)?;
                }
                if let Some(state) = &m.mesh {
                    static_index_below(m, args[0], state.max_primitives, "mesh primitive index")?;
                    for &arg in &args[1..] {
                        static_index_below(m, arg, state.max_vertices, "mesh vertex index")?;
                    }
                }
                if m.mesh
                    .as_ref()
                    .is_some_and(|state| state.topology == MeshOutputTopology::Line)
                {
                    require(
                        literal(m, args[3], &i32t)? == 0,
                        "line primitive third index",
                    )?;
                }
                no_result(inst)
            }
            170 => {
                supported(m.stage == Stage::Mesh, "getMeshPayload outside mesh shader")?;
                require(args.is_empty(), "getMeshPayload arity")?;
                let bytes = payload_pointer(m, result(m, inst)?)?;
                require(
                    m.mesh
                        .as_ref()
                        .is_some_and(|state| bytes <= state.payload_bytes as usize),
                    "mesh payload type exceeds metadata size",
                )?;
                Ok(())
            }
            171 | 172 => {
                supported(
                    m.stage == Stage::Mesh,
                    "mesh output store outside mesh shader",
                )?;
                require(args.len() == 5, "mesh output store arity")?;
                let signatures = if opcode == 171 {
                    &m.outputs
                } else {
                    &m.primitive_outputs
                };
                let id = literal(m, args[0], &i32t)?;
                let sig = signatures
                    .iter()
                    .find(|s| u64::from(s.id) == id)
                    .ok_or(invalid("mesh output signature element"))?;
                let row = literal(m, args[1], &i32t)?;
                let col = literal(m, args[2], &i8t)?;
                require(
                    row < u64::from(sig.rows) && col < u64::from(sig.columns),
                    "mesh output signature coordinates",
                )?;
                let expected = if sig.component_type == 9 {
                    &float
                } else {
                    &i32t
                };
                typed(m, args[3], expected)?;
                ordinary(m, args[3])?;
                typed(m, args[4], &i32t)?;
                ordinary(m, args[4])?;
                if let Some(state) = &m.mesh {
                    static_index_below(
                        m,
                        args[4],
                        if opcode == 171 {
                            state.max_vertices
                        } else {
                            state.max_primitives
                        },
                        "mesh output index",
                    )?;
                }
                no_result(inst)
            }
            173 => {
                supported(
                    m.stage == Stage::Amplification,
                    "dispatchMesh outside amplification shader",
                )?;
                supported(block == 0, "dispatchMesh outside uniform entry block")?;
                require(args.len() == 4, "dispatchMesh arity")?;
                for &arg in &args[..3] {
                    typed(m, arg, &i32t)?;
                    ordinary(m, arg)?;
                }
                let bytes = payload_pointer(m, m.value_type(args[3])?)?;
                require(
                    m.amplification
                        .as_ref()
                        .is_some_and(|state| bytes <= state.payload_bytes as usize),
                    "amplification payload type exceeds metadata size",
                )?;
                no_result(inst)
            }
            178 => {
                supported(m.stage == Stage::Compute, "RayQuery stage profile")?;
                supported(m.shader_model.1 >= 5, "RayQuery shader model")?;
                require(args.len() == 1, "allocateRayQuery arity")?;
                let flags = literal(m, args[0], &i32t)?;
                require(matches!(flags, 0 | 1), "bounded RayQuery template flags")?;
                supported(mesh_count(m, 178) == 1, "multiple RayQuery objects")?;
                result_type(m, inst, &i32t)
            }
            179 => {
                supported(m.stage == Stage::Compute, "RayQuery stage profile")?;
                require(args.len() == 12, "rayQuery TraceRayInline arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                let (class, shape, _, _) = self.resource_handle_info(args[1])?;
                require(class == 0 && shape == 16, "acceleration structure handle")?;
                let flags = literal(m, args[2], &i32t)?;
                require(
                    flags & !0x231 == 0
                        && flags & 0x30 != 0x30
                        && !(flags & 1 != 0 && flags & 2 != 0),
                    "bounded RayQuery ray flags",
                )?;
                typed(m, args[3], &i32t)?;
                ordinary(m, args[3])?;
                for &arg in &args[4..] {
                    ordinary(m, arg)?;
                    typed(m, arg, &float)?;
                }
                no_result(inst)
            }
            180 => {
                require(args.len() == 1, "rayQuery Proceed arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                result_type(m, inst, &boolt)
            }
            181 => {
                require(args.len() == 1, "rayQuery Abort arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                no_result(inst)
            }
            182 => {
                require(args.len() == 1, "rayQuery commit non-opaque arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                no_result(inst)
            }
            185 => {
                require(args.len() == 1, "RayQuery candidate type arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                result_type(m, inst, &i32t)
            }
            184 | 195 | 200 | 207 | 210 => {
                require(args.len() == 1, "RayQuery scalar arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                result_type(m, inst, if opcode == 200 { &float } else { &i32t })
            }
            194 => {
                require(args.len() == 2, "RayQuery barycentrics arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                require(literal(m, args[1], &i8t)? < 2, "barycentric component")?;
                result_type(m, inst, &float)
            }
            196 | 197 => {
                require(args.len() == 2, "RayQuery world vector arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                require(literal(m, args[1], &i8t)? < 3, "world ray component")?;
                result_type(m, inst, &float)
            }
            198 => {
                require(args.len() == 1, "RayQuery RayTMin arity")?;
                ordinary(m, args[0])?;
                typed(m, args[0], &i32t)?;
                result_type(m, inst, &float)
            }
            216 => {
                require(args.len() == 2, "annotateHandle arity")?;
                require(handle(m, result(m, inst)?), "annotateHandle result type")?;
                self.handle_resolution(inst.result.ok_or(invalid("annotateHandle result"))?)?;
                Ok(())
            }
            218 => {
                supported(m.shader_model.1 >= 6, "descriptor heap shader model")?;
                require(args.len() == 3, "createHandleFromHeap arity")?;
                require(
                    handle(m, result(m, inst)?),
                    "createHandleFromHeap result type",
                )?;
                typed(m, args[0], &i32t)?;
                ordinary(m, args[0])?;
                let sampler = literal(m, args[1], &boolt)?;
                let nonuniform = literal(m, args[2], &boolt)?;
                require(
                    sampler <= 1 && nonuniform <= 1,
                    "descriptor heap boolean operand",
                )?;
                require(
                    m.shader_flags & (1 << if sampler == 1 { 31 } else { 30 }) != 0,
                    "missing descriptor heap shader flag",
                )?;
                // The bounded profile cannot prove arbitrary dynamic indices
                // uniform. A nonconstant index therefore has to carry the
                // explicit nonuniform operand; literal indices may use zero.
                require(
                    nonuniform == 1 || m.constant_bits(args[0]).is_ok(),
                    "dynamic descriptor heap index without nonuniform",
                )?;
                Ok(())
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
            Op::ExtractElement { vector, index } => {
                operand(*vector)?;
                operand(*index)?;
                typed(m, *index, &Type::Int(32))?;
                ordinary(m, *index)?;
                let Type::Vector { element, .. } = ty(*vector)? else {
                    return Err(invalid("extractelement vector type"));
                };
                result_type(m, inst, &m.types[*element])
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
                let base_definition = self.definitions[*pointer];
                let base_is_payload = base_definition.is_some_and(|definition| {
                    matches!(
                        m.blocks[definition.block].instructions[definition.instruction].op,
                        Op::Call { opcode: 170, .. }
                    )
                });
                supported(
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh)
                        && (m.values[*pointer].kind == ValueKind::Global || base_is_payload),
                    "GEP non-TGSM pointer",
                )?;
                require(!indices.is_empty() && indices.len() <= 4, "TGSM GEP arity")?;
                require(
                    literal(m, indices[0], &Type::Int(32))? == 0,
                    "TGSM object base",
                )?;
                for &index in &indices[1..] {
                    typed(m, index, &Type::Int(32))?;
                    ordinary(m, index)?;
                }
                require(
                    shared_word_pointer(m, result(m, inst)?),
                    "GEP result pointer type",
                )
            }
            Op::Load { pointer } => {
                operand(*pointer)?;
                supported(
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh)
                        && shared_word_pointer(m, ty(*pointer)?)
                        && self.definitions[*pointer].is_some(),
                    "non-TGSM load",
                )?;
                let Type::Pointer { pointee, .. } = ty(*pointer)? else {
                    return Err(invalid("load pointer type"));
                };
                result_type(m, inst, &m.types[*pointee])
            }
            Op::Store { pointer, value } => {
                operand(*pointer)?;
                operand(*value)?;
                supported(
                    matches!(m.stage, Stage::Compute | Stage::Amplification | Stage::Mesh)
                        && pointer_to_i32(m, ty(*pointer)?)
                        && self.definitions[*pointer].is_some(),
                    "non-TGSM store",
                )?;
                let Type::Pointer { pointee, .. } = ty(*pointer)? else {
                    return Err(invalid("store pointer type"));
                };
                typed(m, *value, &m.types[*pointee])?;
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
        } else if sig.name.eq_ignore_ascii_case("SV_RenderTargetArrayIndex") {
            4
        } else if sig.name.eq_ignore_ascii_case("SV_ViewportArrayIndex") {
            5
        } else if sig.name.eq_ignore_ascii_case("SV_PrimitiveID") {
            10
        } else if sig.name.eq_ignore_ascii_case("SV_CullPrimitive") {
            27
        } else {
            0
        };
        require(sig.semantic_kind == kind, "signature semantic kind")?;
        supported(
            matches!(sig.interpolation, 0 | 1 | 2 | 4) && (sig.interpolation != 4 || kind == 3),
            "signature interpolation profile",
        )?;
        supported(
            sig.rows == 1
                && (1..=4).contains(&sig.columns)
                && matches!(sig.component_type, 4 | 5 | 9)
                && sig.semantic_index == 0
                && sig.start_column == 0,
            "signature shape",
        )?;
    }
    Ok(())
}

fn validate_layout(module: &Module) -> Result<(), Error> {
    supported(
        module.shader_model.0 == 6 && module.shader_model.1 <= 6,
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
    if matches!(
        module.stage,
        Stage::Compute | Stage::Amplification | Stage::Mesh
    ) {
        let [x, y, z] = module.threads;
        let product = u128::from(x) * u128::from(y) * u128::from(z);
        let limit: u128 = if module.stage == Stage::Compute {
            1024
        } else {
            128
        };
        supported(
            x > 0 && x <= 1024 && y > 0 && y <= 1024 && z > 0 && z <= 64 && product <= limit,
            "threadgroup dimensions",
        )?;
    } else {
        require(module.threads == [1, 1, 1], "graphics compute dimensions")?;
    }
    match module.stage {
        Stage::Compute => require(
            module.inputs.is_empty()
                && module.outputs.is_empty()
                && module.primitive_outputs.is_empty(),
            "compute signatures",
        )?,
        Stage::Amplification => require(
            module.inputs.is_empty()
                && module.outputs.is_empty()
                && module.primitive_outputs.is_empty(),
            "amplification signatures",
        )?,
        Stage::Mesh => require(module.inputs.is_empty(), "mesh input signature")?,
        _ => require(
            module.primitive_outputs.is_empty(),
            "primitive signature outside mesh",
        )?,
    }
    if let Some(mesh) = &module.mesh {
        require(
            module.stage == Stage::Mesh,
            "mesh state outside mesh shader",
        )?;
        supported(
            (1..=256).contains(&mesh.max_vertices)
                && (1..=256).contains(&mesh.max_primitives)
                && mesh.payload_bytes <= 16 * 1024,
            "mesh output or payload limits",
        )?;
    } else {
        require(module.stage != Stage::Mesh, "missing mesh state")?;
    }
    if let Some(amplification) = &module.amplification {
        require(
            module.stage == Stage::Amplification,
            "amplification state outside amplification shader",
        )?;
        supported(
            amplification.payload_bytes <= 16 * 1024,
            "amplification payload bytes",
        )?;
    } else {
        require(
            module.stage != Stage::Amplification,
            "missing amplification state",
        )?;
    }
    signatures(&module.inputs)?;
    signatures(&module.outputs)?;
    signatures(&module.primitive_outputs)?;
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
        Stage::Pixel => {
            let input_names = module
                .inputs
                .iter()
                .map(|sig| sig.name.as_str())
                .collect::<Vec<_>>();
            let standard = input_names == ["SV_Position", "COLOR"]
                && module.inputs.iter().all(|sig| sig.columns == 4);
            let primitive = input_names == ["SV_Position", "COLOR", "SV_PrimitiveID"]
                && module.inputs[..2].iter().all(|sig| sig.columns == 4)
                && module.inputs[2].rows == 1
                && module.inputs[2].columns == 1
                && module.inputs[2].component_type == 5
                && module.inputs[2].interpolation == 1;
            supported(
                (standard || primitive) && names(&module.outputs, &["SV_Target"]),
                "pixel signature binding profile",
            )?;
        }
        Stage::Compute => {}
        Stage::Amplification => {}
        Stage::Mesh => supported(
            module.outputs.iter().any(|sig| sig.semantic_kind == 3),
            "mesh position output",
        )?,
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
                (Stage::Compute, 0, 16) => r.binding == 0,
                (Stage::Compute | Stage::Amplification | Stage::Mesh, 0 | 1, 11) => {
                    r.binding < 4 && r.stride.is_none()
                }
                (Stage::Compute | Stage::Amplification | Stage::Mesh, 0 | 1, 12) => {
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
                (Stage::Compute | Stage::Amplification | Stage::Mesh, 2, bytes) => {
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
                    matches!(
                        module.stage,
                        Stage::Compute | Stage::Amplification | Stage::Mesh
                    ) && shared_object(module, ty),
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
            ValueKind::Constant(Constant::Aggregate(fields)) => {
                // Resource annotation metadata is the only aggregate constant
                // admitted to the execution profile: exactly two i32 words.
                let Type::Struct(types) = ty else {
                    return Err(unsupported("aggregate constant execution"));
                };
                require(
                    types.len() == 2
                        && types
                            .iter()
                            .all(|&field| module.types[field] == Type::Int(32))
                        && fields.len() == 2
                        && fields.iter().all(|&field| {
                            matches!(
                                module.values[field].kind,
                                ValueKind::Constant(Constant::Bits(_))
                            )
                        }),
                    "resource properties constant",
                )?;
            }
            ValueKind::Constant(Constant::Data(_) | Constant::Cast { .. }) => {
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
                Op::Call { args, .. } if args.len() > 12 => {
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

    // Cross-instruction mesh/amplification rules from the public validator:
    // the count/payload/launch intrinsics are single-call operations, output
    // writes are dominated by SetMeshOutputCounts, and DispatchMesh exists in
    // every amplification shader. Xenora's bounded profile further requires
    // the launch/count collective operations in the uniform entry block.
    if module.stage == Stage::Mesh {
        require(
            mesh_count(module, 168) == 1,
            "setMeshOutputCounts call count",
        )?;
        require(mesh_count(module, 170) <= 1, "getMeshPayload call count")?;
        let counts =
            intrinsic_position(module, 168).ok_or(invalid("missing setMeshOutputCounts"))?;
        for (block, body) in module.blocks.iter().enumerate() {
            for (position, inst) in body.instructions.iter().enumerate() {
                if matches!(
                    inst.op,
                    Op::Call {
                        opcode: 169 | 171 | 172,
                        ..
                    }
                ) {
                    require(
                        counts.0 == block && counts.1 < position
                            || counts.0 != block && analysis.dominators[block][counts.0],
                        "mesh output write is not dominated by setMeshOutputCounts",
                    )?;
                }
            }
        }
    } else {
        require(
            mesh_count(module, 168)
                + mesh_count(module, 169)
                + mesh_count(module, 170)
                + mesh_count(module, 171)
                + mesh_count(module, 172)
                == 0,
            "mesh intrinsic outside mesh shader",
        )?;
    }
    if module.stage == Stage::Amplification {
        require(mesh_count(module, 173) == 1, "dispatchMesh call count")?;
    } else {
        require(
            mesh_count(module, 173) == 0,
            "dispatchMesh outside amplification shader",
        )?;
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
            primitive_outputs: vec![],
            mesh: None,
            amplification: None,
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
