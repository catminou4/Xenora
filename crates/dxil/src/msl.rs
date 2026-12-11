// SPDX-License-Identifier: GPL-3.0-or-later
//! Lower validated DXIL SSA to Metal Shading Language. The native dispatch
//! uses bounded CBV, SRV and UAV views and a transactional fault word.
use std::fmt::Write;

use crate::dxil::{Constant, Instruction, Module, Op, Resource, Stage, Type, ValueKind};
use crate::{Error, validate};

const MAX_SOURCE: usize = 64 * 1024;
const MAX_TRANSITIONS: usize = 4096;
const FMA_HEADER: &str = include_str!("fma.metal");
const HEADER: &str = r#"#include <metal_stdlib>
using namespace metal;
inline uint dx_read(device const uint* b, ulong i, uint n, thread bool& ok) {
    if (i >= n) { ok = false; return 0u; }
    return b[i];
}
inline void dx_write(device uint* b, ulong i, uint n, uint v, thread bool& ok) {
    if (i >= n) { ok = false; return; }
    b[i] = v;
}
"#;

fn unsupported(reason: &'static str) -> Error {
    Error::Unsupported(reason)
}

fn emit(out: &mut String, args: std::fmt::Arguments<'_>) {
    out.write_fmt(args).expect("writing String cannot fail");
}

fn uses_fma(module: &Module) -> bool {
    module.blocks.iter().any(|block| {
        block
            .instructions
            .iter()
            .any(|instruction| matches!(instruction.op, Op::Call { opcode: 47, .. }))
    })
}

fn handle_type(module: &Module, id: usize) -> bool {
    matches!(module.types.get(id), Some(Type::Struct(fields)) if fields.len() == 1
        && matches!(module.types.get(fields[0]), Some(Type::Pointer { pointee, address_space: 0 })
        if module.types.get(*pointee) == Some(&Type::Int(8))))
}

fn type_name(module: &Module, id: usize, prefix: &str) -> Result<String, Error> {
    let name = match module
        .types
        .get(id)
        .ok_or(Error::InvalidDxil("MSL type reference"))?
    {
        Type::Void => "void",
        Type::Int(1) => "bool",
        Type::Int(8) => "uchar",
        Type::Int(16) => "ushort",
        Type::Int(32) => "uint",
        Type::Int(64) | Type::Double => "ulong",
        Type::Float => "float",
        Type::Half => "half",
        Type::Pointer {
            address_space: 3, ..
        } => "uint",
        Type::Struct(_) if handle_type(module, id) => "uint",
        Type::Struct(_) => return Ok(format!("{prefix}Type{id}")),
        Type::Vector { element, count } if (2..=4).contains(count) => {
            let name = type_name(module, *element, prefix)?;
            return Ok(format!("{name}{count}"));
        }
        _ => return Err(unsupported("MSL value type")),
    };
    Ok(name.to_owned())
}

fn signed_name(ty: &Type) -> Result<&'static str, Error> {
    match ty {
        Type::Int(8) => Ok("char"),
        Type::Int(16) => Ok("short"),
        Type::Int(32) => Ok("int"),
        Type::Int(64) => Ok("long"),
        _ => Err(unsupported("MSL signed operand type")),
    }
}

fn signed(ty: &Type, value: &str) -> Result<String, Error> {
    Ok(format!("as_type<{}>({value})", signed_name(ty)?))
}

fn bits_to_word(ty: &Type, expression: &str) -> Result<String, Error> {
    match ty {
        Type::Int(32) => Ok(expression.to_owned()),
        Type::Float => Ok(format!("as_type<uint>({expression})")),
        _ => Err(unsupported("32-bit resource component type")),
    }
}

fn word_to_bits(ty: &Type, expression: &str) -> Result<String, Error> {
    match ty {
        Type::Int(32) => Ok(expression.to_owned()),
        Type::Float => Ok(format!("as_type<float>({expression})")),
        _ => Err(unsupported("32-bit resource component type")),
    }
}

struct Lower<'a> {
    module: &'a Module,
    prefix: &'static str,
    globals: Vec<(usize, u32, u32)>,
    shared_words: u32,
    image_store: bool,
}

impl<'a> Lower<'a> {
    fn new(module: &'a Module, prefix: &'static str) -> Result<Self, Error> {
        let mut globals = Vec::new();
        let mut shared_words = 0u32;
        for (id, value) in module.values.iter().enumerate() {
            if !matches!(value.kind, ValueKind::Global) {
                continue;
            }
            if let Type::Pointer {
                pointee,
                address_space: 3,
            } = module.value_type(id)?
            {
                let words = match module.types.get(*pointee) {
                    Some(Type::Array { element, count })
                        if module.types.get(*element) == Some(&Type::Int(32)) =>
                    {
                        *count
                    }
                    _ => return Err(unsupported("threadgroup global layout")),
                };
                globals.push((id, shared_words, words));
                shared_words = shared_words
                    .checked_add(words)
                    .ok_or(Error::Limit("threadgroup words"))?;
            }
        }
        if shared_words > 8192 {
            return Err(Error::Limit("threadgroup words"));
        }
        Ok(Self {
            module,
            prefix,
            globals,
            shared_words,
            image_store: false,
        })
    }

    fn type_of(&self, value: usize) -> Result<String, Error> {
        let ty = self
            .module
            .values
            .get(value)
            .ok_or(Error::InvalidDxil("MSL value reference"))?
            .ty;
        type_name(self.module, ty, self.prefix)
    }

    fn value(&self, id: usize) -> Result<String, Error> {
        self.value_inner(id, 0)
    }

    fn value_inner(&self, id: usize, depth: usize) -> Result<String, Error> {
        if depth > 32 {
            return Err(Error::Limit("constant aggregate depth"));
        }
        let value = self
            .module
            .values
            .get(id)
            .ok_or(Error::InvalidDxil("MSL value reference"))?;
        Ok(match &value.kind {
            ValueKind::Instruction => format!("v{id}"),
            ValueKind::Global => {
                let (_, base, _) = self
                    .globals
                    .iter()
                    .find(|(global, _, _)| *global == id)
                    .ok_or(unsupported("non-threadgroup global operand"))?;
                format!("{base}u")
            }
            ValueKind::Constant(constant) => {
                let ty = self.type_of(id)?;
                match constant {
                    Constant::Null | Constant::Undef => format!("{ty}{{}}"),
                    Constant::Bits(bits) => match self.module.value_type(id)? {
                        Type::Int(1) => {
                            if *bits & 1 != 0 {
                                "true".to_owned()
                            } else {
                                "false".to_owned()
                            }
                        }
                        Type::Int(8 | 16 | 32) => format!("{ty}({}u)", *bits as u32),
                        Type::Int(64) | Type::Double => format!("{bits}ul"),
                        Type::Float => format!("as_type<float>({}u)", *bits as u32),
                        Type::Half => format!("as_type<half>(ushort({}u))", *bits as u16),
                        _ => return Err(unsupported("constant value type")),
                    },
                    Constant::Aggregate(elements) => {
                        let elements = elements
                            .iter()
                            .map(|element| self.value_inner(*element, depth + 1))
                            .collect::<Result<Vec<_>, _>>()?;
                        format!("{ty}{{{}}}", elements.join(", "))
                    }
                    Constant::Data(_) | Constant::Cast { .. } => {
                        return Err(unsupported("MSL constant expression"));
                    }
                }
            }
            _ => return Err(unsupported("MSL operand kind")),
        })
    }

    fn immediate(&self, id: usize) -> Result<u32, Error> {
        u32::try_from(self.module.constant_bits(id)?)
            .map_err(|_| Error::InvalidDxil("immediate width"))
    }

    fn structures(&self, out: &mut String) -> Result<(), Error> {
        // Only structs actually materialized as instruction results are needed;
        // recursively emit their component structs before their declarations.
        let mut emitted = vec![false; self.module.types.len()];
        let mut visiting = vec![false; self.module.types.len()];
        for block in &self.module.blocks {
            for instruction in &block.instructions {
                if let Some(id) = instruction.result {
                    self.structure(
                        out,
                        self.module.values[id].ty,
                        &mut emitted,
                        &mut visiting,
                        0,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn structure(
        &self,
        out: &mut String,
        id: usize,
        emitted: &mut [bool],
        visiting: &mut [bool],
        depth: usize,
    ) -> Result<(), Error> {
        if depth > 32 {
            return Err(Error::Limit("MSL aggregate nesting"));
        }
        let Type::Struct(fields) = &self.module.types[id] else {
            return Ok(());
        };
        if handle_type(self.module, id) || emitted[id] {
            return Ok(());
        }
        if visiting[id] {
            return Err(Error::InvalidDxil("recursive value struct"));
        }
        visiting[id] = true;
        for &field in fields {
            self.structure(out, field, emitted, visiting, depth + 1)?;
        }
        emit(out, format_args!("struct {}Type{id} {{\n", self.prefix));
        for (index, field) in fields.iter().enumerate() {
            let ty = type_name(self.module, *field, self.prefix)?;
            emit(out, format_args!("  {ty} f{index};\n"));
        }
        out.push_str("};\n");
        visiting[id] = false;
        emitted[id] = true;
        Ok(())
    }

    fn binary(
        &self,
        out: &mut String,
        result: usize,
        opcode: u64,
        lhs: usize,
        rhs: usize,
    ) -> Result<(), Error> {
        let a = self.value(lhs)?;
        let b = self.value(rhs)?;
        let ty = self.module.value_type(lhs)?;
        let target = self.type_of(result)?;
        let expression = match ty {
            Type::Float | Type::Half => match opcode {
                0 => format!("{a} + {b}"),
                1 => format!("{a} - {b}"),
                2 => format!("{a} * {b}"),
                4 => format!("{a} / {b}"),
                6 => format!("fmod({a}, {b})"),
                _ => return Err(unsupported("floating LLVM binary opcode")),
            },
            Type::Int(width) => match opcode {
                0 => format!("{a} + {b}"),
                1 => format!("{a} - {b}"),
                2 => format!("{a} * {b}"),
                3 | 5 => {
                    let operator = if opcode == 3 { '/' } else { '%' };
                    emit(out, format_args!("      if ({b} == 0) valid = false;\n"));
                    format!("({b} != 0 ? {a} {operator} {b} : {target}{{}})")
                }
                4 | 6 => {
                    let a = signed(ty, &a)?;
                    let b = signed(ty, &b)?;
                    let operator = if opcode == 4 { '/' } else { '%' };
                    let min = 1u64 << (width - 1);
                    let sn = signed_name(ty)?;
                    let lowest = format!("as_type<{sn}>({target}({min}ul))");
                    let guard = format!("({b} != 0 && !({a} == {lowest} && {b} == -1))");
                    emit(out, format_args!("      if (!{guard}) valid = false;\n"));
                    format!(
                        "({guard} ? as_type<{target}>({sn}({a} {operator} {b})) : {target}{{}})"
                    )
                }
                7..=9 => {
                    let operator = if opcode == 7 { "<<" } else { ">>" };
                    emit(
                        out,
                        format_args!("      if ({b} >= {width}u) valid = false;\n"),
                    );
                    if opcode == 9 {
                        let a = signed(ty, &a)?;
                        let sn = signed_name(ty)?;
                        format!(
                            "({b} < {width}u ? as_type<{target}>({sn}({a} >> {b})) : {target}{{}})"
                        )
                    } else {
                        format!("({b} < {width}u ? {target}({a} {operator} {b}) : {target}{{}})")
                    }
                }
                10 => format!("{a} & {b}"),
                11 => format!("{a} | {b}"),
                12 => format!("{a} ^ {b}"),
                _ => return Err(unsupported("integer LLVM binary opcode")),
            },
            _ => return Err(unsupported("MSL binary type")),
        };
        emit(
            out,
            format_args!("      v{result} = {target}({expression});\n"),
        );
        Ok(())
    }

    fn compare(&self, predicate: u64, lhs: usize, rhs: usize) -> Result<String, Error> {
        let a = self.value(lhs)?;
        let b = self.value(rhs)?;
        let ty = self.module.value_type(lhs)?;
        if matches!(ty, Type::Float | Type::Half) {
            let ordered = format!("(!isnan({a}) && !isnan({b}))");
            let operator = match predicate {
                1 | 9 => "==",
                2 | 10 => ">",
                3 | 11 => ">=",
                4 | 12 => "<",
                5 | 13 => "<=",
                6 | 14 => "!=",
                0 => return Ok("false".into()),
                7 => return Ok(ordered),
                8 => return Ok(format!("!{ordered}")),
                15 => return Ok("true".into()),
                _ => return Err(unsupported("floating comparison")),
            };
            return Ok(if predicate < 8 {
                format!("({ordered} && {a} {operator} {b})")
            } else {
                format!("(!{ordered} || {a} {operator} {b})")
            });
        }
        let operator = match predicate {
            32 => "==",
            33 => "!=",
            34 | 38 => ">",
            35 | 39 => ">=",
            36 | 40 => "<",
            37 | 41 => "<=",
            _ => return Err(unsupported("integer comparison")),
        };
        let (a, b) = if predicate >= 38 {
            (signed(ty, &a)?, signed(ty, &b)?)
        } else {
            (a, b)
        };
        Ok(format!("({a} {operator} {b})"))
    }

    fn cast(
        &self,
        out: &mut String,
        result: usize,
        opcode: u64,
        value: usize,
    ) -> Result<(), Error> {
        let source = self.value(value)?;
        let dest = self.type_of(result)?;
        let source_type = self.module.value_type(value)?;
        let dest_type = self.module.value_type(result)?;
        let expression = match opcode {
            0 => {
                if dest_type == &Type::Int(1) {
                    format!("bool({source} & 1u)")
                } else {
                    format!("{dest}({source})")
                }
            }
            1 | 5 | 7 | 8 => format!("{dest}({source})"),
            2 => {
                if source_type == &Type::Int(1) {
                    format!("({source} ? {dest}(-1) : {dest}(0))")
                } else {
                    format!("{dest}({})", signed(source_type, &source)?)
                }
            }
            6 => format!("{dest}({})", signed(source_type, &source)?),
            3 | 4 => {
                let Type::Int(width) = dest_type else {
                    return Err(unsupported("float cast target"));
                };
                let bound = if opcode == 3 { 0 } else { 1u128 << (width - 1) };
                let high = if opcode == 3 { 1u128 << width } else { bound };
                let low = if opcode == 3 {
                    "0.0f".to_owned()
                } else {
                    format!("-{bound}.0f")
                };
                // LLVM conversions truncate toward zero before testing the integer range.
                let guard = format!("(trunc({source}) >= {low} && trunc({source}) < {high}.0f)");
                emit(out, format_args!("      if (!{guard}) valid = false;\n"));
                if opcode == 3 {
                    format!("({guard} ? {dest}({source}) : {dest}{{}})")
                } else {
                    format!(
                        "({guard} ? as_type<{dest}>({}({source})) : {dest}{{}})",
                        signed_name(dest_type)?
                    )
                }
            }
            11 => format!("as_type<{dest}>({source})"),
            _ => return Err(unsupported("MSL cast opcode")),
        };
        emit(out, format_args!("      v{result} = {expression};\n"));
        Ok(())
    }

    fn handle_resource(&self, handle: usize) -> Result<&Resource, Error> {
        for block in &self.module.blocks {
            for instruction in &block.instructions {
                if instruction.result == Some(handle)
                    && let Op::Call { opcode: 57, args } = &instruction.op
                {
                    let class = self.immediate(args[0])?;
                    let id = self.immediate(args[1])?;
                    return self
                        .module
                        .resources
                        .iter()
                        .find(|r| r.class == class && r.id == id)
                        .ok_or(Error::InvalidDxil("resource handle range"));
                }
            }
        }
        Err(unsupported(
            "resource handle must originate in createHandle",
        ))
    }

    fn resource_slot(resource: &Resource) -> Result<u32, Error> {
        match (resource.class, resource.binding) {
            (2, 0) => Ok(0),
            (0, 0..=3) => Ok(1 + resource.binding),
            (1, 0..=3) => Ok(5 + resource.binding),
            (3, 0) => Ok(9),
            _ => Err(unsupported("native resource binding")),
        }
    }

    fn buffer_name(slot: u32) -> String {
        match slot {
            0 => "cb".to_owned(),
            1..=4 => format!("srv{}", slot - 1),
            5..=8 => format!("uav{}", slot - 5),
            _ => unreachable!("checked native buffer slot"),
        }
    }

    fn assign_aggregate(
        &self,
        out: &mut String,
        result: usize,
        words: &[String],
        status: bool,
    ) -> Result<(), Error> {
        let Type::Struct(fields) = self.module.value_type(result)? else {
            return Err(Error::InvalidDxil("resource result struct"));
        };
        if fields.len() != words.len() + usize::from(status) {
            return Err(Error::InvalidDxil("resource result components"));
        }
        let mut expressions = fields
            .iter()
            .zip(words)
            .map(|(&ty, word)| word_to_bits(&self.module.types[ty], word))
            .collect::<Result<Vec<_>, _>>()?;
        if status {
            expressions.push("0u".into());
        }
        let ty = self.type_of(result)?;
        let expression = expressions.join(", ");
        emit(
            out,
            format_args!("      v{result} = {ty}{{{expression}}};\n"),
        );
        Ok(())
    }

    fn resource_call(
        &self,
        out: &mut String,
        result: Option<usize>,
        opcode: u32,
        args: &[usize],
    ) -> Result<(), Error> {
        let resource = self.handle_resource(args[0])?;
        let slot = Self::resource_slot(resource)?;
        if slot > 8 {
            return Err(unsupported("sampler as buffer"));
        }
        let buffer = Self::buffer_name(slot);
        let length = if self.module.stage == Stage::Compute {
            format!("parameters[{}]", 4 + slot)
        } else if self.module.stage == Stage::Vertex && slot == 0 {
            "12u".to_owned()
        } else {
            return Err(unsupported("buffer not bound by raster backend"));
        };
        if opcode == 59 {
            let result = result.ok_or(Error::InvalidDxil("CBV return"))?;
            if slot != 0 {
                return Err(Error::InvalidDxil("CBV class"));
            }
            let row = self.value(args[1])?;
            let declared_words = resource.shape / 4;
            emit(
                out,
                format_args!(
                    "      if (ulong({row}) * 4ul + 4ul > {declared_words}ul) valid = false;\n"
                ),
            );
            let words: Vec<_> = (0..4)
                .map(|index| {
                    format!("dx_read({buffer}, ulong({row}) * 4ul + {index}ul, {length}, valid)")
                })
                .collect();
            // Separate reads avoid unspecified evaluation order of valid writes.
            for (index, word) in words.iter().enumerate() {
                emit(
                    out,
                    format_args!("      uint w{result}_{index} = {word};\n"),
                );
            }
            let names: Vec<_> = (0..4).map(|i| format!("w{result}_{i}")).collect();
            return self.assign_aggregate(out, result, &names, false);
        }
        if self.module.stage != Stage::Compute
            || self.image_store
            || !matches!(resource.shape, 11 | 12)
        {
            return Err(unsupported("native word buffer binding"));
        }
        let mask = match opcode {
            68 => 15,
            139 => self.immediate(args[3])?,
            69 | 140 => self.immediate(args[7])?,
            _ => return Err(unsupported("word buffer opcode")),
        };
        let coordinate = self.value(args[1])?;
        let byte_address = if resource.shape == 12 {
            let stride = resource
                .stride
                .ok_or(Error::InvalidDxil("structured stride"))?;
            let offset = self.value(args[2])?;
            let bytes = mask.count_ones() * 4;
            emit(
                out,
                format_args!(
                    "      if (({offset} & 3u) != 0u || ulong({offset}) + {bytes}ul > {stride}ul) valid = false;\n"
                ),
            );
            format!("(ulong({coordinate}) * {stride}ul + ulong({offset}))")
        } else {
            emit(
                out,
                format_args!("      if (({coordinate} & 3u) != 0u) valid = false;\n"),
            );
            format!("ulong({coordinate})")
        };
        let index = format!("({byte_address} / 4ul)");
        match opcode {
            68 | 139 => {
                let result = result.ok_or(Error::InvalidDxil("buffer load return"))?;
                let mut words = Vec::new();
                for component in 0..4 {
                    let word = format!("w{result}_{component}");
                    let expression = if mask & (1 << component) != 0 {
                        format!("dx_read({buffer}, {index} + {component}ul, {length}, valid)")
                    } else {
                        "0u".into()
                    };
                    emit(out, format_args!("      uint {word} = {expression};\n"));
                    words.push(word);
                }
                self.assign_aggregate(out, result, &words, true)?;
            }
            69 | 140 => {
                if resource.class != 1 {
                    return Err(Error::InvalidDxil("write requires UAV"));
                }
                for component in 0..4 {
                    if mask & (1 << component) != 0 {
                        let value = args[3 + component];
                        let word =
                            bits_to_word(self.module.value_type(value)?, &self.value(value)?)?;
                        emit(
                            out,
                            format_args!(
                                "      dx_write({buffer}, {index} + {component}ul, {length}, {word}, valid);\n"
                            ),
                        );
                    }
                }
            }
            _ => return Err(unsupported("MSL resource opcode")),
        }
        Ok(())
    }

    fn texture_call(
        &self,
        out: &mut String,
        result: Option<usize>,
        opcode: u32,
        args: &[usize],
    ) -> Result<(), Error> {
        let resource = self.handle_resource(args[0])?;
        if resource.shape != 2 || resource.binding != 0 || resource.component_type != Some(9) {
            return Err(unsupported("native RGBA8 texture binding"));
        }
        if opcode == 67 {
            if !self.image_store || resource.class != 1 {
                return Err(unsupported(
                    "TextureStore requires native image-store dispatch",
                ));
            }
            let x = self.value(args[1])?;
            let y = self.value(args[2])?;
            let color = args[4..8]
                .iter()
                .map(|&id| self.value(id))
                .collect::<Result<Vec<_>, _>>()?
                .join(", ");
            // Guard each write and the non-finite conversion before calling the
            // native texture. The typed-image backend visibly reports faults.
            emit(
                out,
                format_args!(
                    "      {{ float4 texel({color}); uint2 coord({x}, {y});\n        if (coord.x >= image.get_width() || coord.y >= image.get_height() || !all(isfinite(texel))) valid = false;\n        else if (valid) image.write(clamp(texel, float4(0.0f), float4(1.0f)), coord); }}\n"
                ),
            );
            return Ok(());
        }
        if self.module.stage != Stage::Pixel || resource.class != 0 {
            return Err(unsupported("native sampled fragment texture"));
        }
        let result = result.ok_or(Error::InvalidDxil("texture read result"))?;
        let sample = if opcode == 66 {
            let x = self.value(args[2])?;
            let y = self.value(args[3])?;
            // DirectX TextureLoad returns zero outside the texture extent.
            format!(
                "(({x} < tex.get_width() && {y} < tex.get_height()) ? tex.read(uint2({x}, {y}), 0u) : float4(0.0f))"
            )
        } else {
            let sampler = self.handle_resource(args[1])?;
            if sampler.class != 3 || sampler.binding != 0 {
                return Err(unsupported("native sampler binding"));
            }
            let x = self.value(args[2])?;
            let y = self.value(args[3])?;
            emit(
                out,
                format_args!("      if (!isfinite({x}) || !isfinite({y})) valid = false;\n"),
            );
            // The admitted texture has one mip, so implicit and explicit LOD0
            // have the same point/clamp sampling result.
            format!(
                "(isfinite({x}) && isfinite({y}) ? tex.sample(samp, float2({x}, {y}), level(0.0f)) : float4(0.0f))"
            )
        };
        emit(
            out,
            format_args!("      float4 sampled{result} = {sample};\n"),
        );
        let words: Vec<_> = (0..4)
            .map(|component| format!("as_type<uint>(sampled{result}[{component}])"))
            .collect();
        self.assign_aggregate(out, result, &words, true)
    }

    fn call(
        &self,
        out: &mut String,
        result: Option<usize>,
        opcode: u32,
        args: &[usize],
    ) -> Result<(), Error> {
        if matches!(opcode, 59 | 68 | 69 | 139 | 140) {
            return self.resource_call(out, result, opcode, args);
        }
        if matches!(opcode, 60 | 62 | 66 | 67) {
            return self.texture_call(out, result, opcode, args);
        }
        let a = args
            .iter()
            .map(|&id| self.value(id))
            .collect::<Result<Vec<_>, _>>()?;
        let expression = match opcode {
            4 => {
                let sig = self.immediate(args[0])?;
                let col = self.immediate(args[2])?;
                let input = match (self.module.stage, sig) {
                    (Stage::Vertex, 0) => "positions[id]",
                    (Stage::Vertex, 1) => "auxiliary[id]",
                    (Stage::Pixel, 0) => "input.position",
                    (Stage::Pixel, 1) => "input.varying",
                    _ => return Err(unsupported("raster input binding")),
                };
                format!("{input}[{col}]")
            }
            5 => {
                let sig = self.immediate(args[0])?;
                let col = self.immediate(args[2])?;
                let output = match (self.module.stage, sig) {
                    (Stage::Vertex, 0) => "position",
                    (Stage::Vertex, 1) => "varying",
                    (Stage::Pixel, 0) => "color",
                    _ => return Err(unsupported("raster output binding")),
                };
                emit(
                    out,
                    format_args!(
                        "      {output}[{col}] = {}; {output}_written |= (1u << {col}u);\n",
                        a[3]
                    ),
                );
                return Ok(());
            }
            6 => format!("fabs({})", a[0]),
            7 => format!(
                "((as_type<uint>({0}) & 0x7fffffffu) > 0x7f800000u ? 0.0f : clamp({0}, 0.0f, 1.0f))",
                a[0]
            ),
            8 => format!("isnan({})", a[0]),
            9 => format!("isinf({})", a[0]),
            10 => format!("isfinite({})", a[0]),
            11 => format!(
                "(isfinite({0}) && fabs({0}) >= as_type<float>(0x00800000u))",
                a[0]
            ),
            12..=29 => {
                let name = match opcode {
                    12 => "cos",
                    13 => "sin",
                    14 => "tan",
                    15 => "acos",
                    16 => "asin",
                    17 => "atan",
                    18 => "cosh",
                    19 => "sinh",
                    20 => "tanh",
                    21 => "exp2",
                    22 => "fract",
                    23 => "log2",
                    24 => "sqrt",
                    25 => "rsqrt",
                    26 => "rint",
                    27 => "floor",
                    28 => "ceil",
                    29 => "trunc",
                    _ => unreachable!(),
                };
                format!("{name}({})", a[0])
            }
            30 => format!("reverse_bits({})", a[0]),
            31 => format!("popcount({})", a[0]),
            32 => format!("({0} == 0u ? 0xffffffffu : uint(ctz({0})))", a[0]),
            33 => format!("({0} == 0u ? 0xffffffffu : uint(clz({0})))", a[0]),
            34 => {
                let normalized = format!("(as_type<int>({0}) < 0 ? ~{0} : {0})", a[0]);
                format!("({normalized} == 0u ? 0xffffffffu : uint(clz({normalized})))")
            }
            35 | 36 => format!(
                "{}({}, {})",
                if opcode == 35 { "fmax" } else { "fmin" },
                a[0],
                a[1]
            ),
            37 | 38 => format!(
                "as_type<uint>({}(as_type<int>({}), as_type<int>({})))",
                if opcode == 37 { "max" } else { "min" },
                a[0],
                a[1]
            ),
            39 | 40 => format!(
                "{}({}, {})",
                if opcode == 39 { "max" } else { "min" },
                a[0],
                a[1]
            ),
            46 => format!("({} * {} + {})", a[0], a[1], a[2]),
            47 => format!("dx_fma64({}, {}, {})", a[0], a[1], a[2]),
            48 | 49 => format!("({} * {} + {})", a[0], a[1], a[2]),
            54..=56 => {
                let count = (opcode - 52) as usize;
                format!(
                    "dot(float{count}({}), float{count}({}))",
                    a[..count].join(", "),
                    a[count..].join(", ")
                )
            }
            57 => {
                let class = self.immediate(args[0])?;
                let range = self.immediate(args[1])?;
                let resource = self
                    .module
                    .resources
                    .iter()
                    .find(|r| r.class == class && r.id == range)
                    .ok_or(Error::InvalidDxil("createHandle resource"))?;
                // One descriptor per range is the native fixed-view ABI.
                if resource.count != 1 || resource.space != 0 {
                    return Err(unsupported("descriptor range addressing"));
                }
                emit(
                    out,
                    format_args!("      if ({} != 0u) valid = false;\n", a[2]),
                );
                format!("{}u", Self::resource_slot(resource)?)
            }
            80 => {
                if self.immediate(args[0])? != 9 {
                    return Err(unsupported("threadgroup barrier flags"));
                }
                out.push_str("      threadgroup_barrier(mem_flags::mem_threadgroup);\n");
                return Ok(());
            }
            82 => {
                emit(
                    out,
                    format_args!(
                        "      if ({}) {{ discarded = true; done = true; break; }}\n",
                        a[0]
                    ),
                );
                return Ok(());
            }
            93..=95 => {
                let intrinsic = match opcode {
                    93 => "tid",
                    94 => "gid",
                    _ => "lid",
                };
                format!("{intrinsic}[{}]", self.immediate(args[0])?)
            }
            96 => "lid.x".to_owned(),
            101 => format!("(ulong({}) | (ulong({}) << 32))", a[0], a[1]),
            102 => {
                let result = result.ok_or(Error::InvalidDxil("splitDouble result"))?;
                let ty = self.type_of(result)?;
                format!("{ty}{{uint({0}), uint({0} >> 32)}}", a[0])
            }
            110 => "simd_is_first()".to_owned(),
            111 => "lane".to_owned(),
            112 => "simd_width".to_owned(),
            113 => format!("simd_any({})", a[0]),
            114 => format!("simd_all({})", a[0]),
            117 => {
                emit(
                    out,
                    format_args!("      if ({} >= simd_width) valid = false;\n", a[1]),
                );
                format!(
                    "simd_shuffle({}, ushort(min({}, simd_width - 1u)))",
                    a[0], a[1]
                )
            }
            118 => format!("simd_broadcast_first({})", a[0]),
            119 => {
                let operation = self.immediate(args[1])?;
                let sign = self.immediate(args[2])?;
                let name = match operation {
                    0 => "simd_sum",
                    1 => "simd_product",
                    2 => "simd_min",
                    3 => "simd_max",
                    _ => return Err(unsupported("wave reduction operation")),
                };
                if sign == 0
                    && matches!(operation, 2 | 3)
                    && self.module.value_type(args[0])? == &Type::Int(32)
                {
                    format!("as_type<uint>({name}(as_type<int>({})))", a[0])
                } else {
                    format!("{name}({})", a[0])
                }
            }
            120 => {
                let name = match self.immediate(args[1])? {
                    0 => "simd_and",
                    1 => "simd_or",
                    2 => "simd_xor",
                    _ => return Err(unsupported("wave bit reduction")),
                };
                format!("{name}({})", a[0])
            }
            _ => return Err(unsupported("DXIL intrinsic in MSL")),
        };
        let result = result.ok_or(Error::InvalidDxil("intrinsic must return a value"))?;
        emit(out, format_args!("      v{result} = {expression};\n"));
        Ok(())
    }

    fn edge(&self, out: &mut String, predecessor: usize, target: usize) -> Result<(), Error> {
        let block = self
            .module
            .blocks
            .get(target)
            .ok_or(Error::InvalidDxil("MSL branch target"))?;
        out.push_str("        {\n");
        // All incoming SSA values are read before the destination PHIs change.
        let mut phis = Vec::new();
        for instruction in &block.instructions {
            let Op::Phi(incoming) = &instruction.op else {
                break;
            };
            let id = instruction.result.ok_or(Error::InvalidDxil("phi result"))?;
            let val = incoming
                .iter()
                .find(|(_, pred)| *pred == predecessor)
                .ok_or(Error::InvalidDxil("phi predecessor"))?
                .0;
            let ty = self.type_of(id)?;
            let source = self.value(val)?;
            emit(out, format_args!("          {ty} phi{id} = {source};\n"));
            phis.push(id);
        }
        for id in phis {
            emit(out, format_args!("          v{id} = phi{id};\n"));
        }
        emit(out, format_args!("          pc = {target}u;\n        }}\n"));
        Ok(())
    }

    fn instruction(
        &self,
        out: &mut String,
        block: usize,
        instruction: &Instruction,
    ) -> Result<(), Error> {
        let result = || {
            instruction
                .result
                .ok_or(Error::InvalidDxil("missing SSA result"))
        };
        match &instruction.op {
            Op::Bin { opcode, lhs, rhs } => self.binary(out, result()?, *opcode, *lhs, *rhs)?,
            Op::Cast { opcode, value } => self.cast(out, result()?, *opcode, *value)?,
            Op::Compare {
                predicate,
                lhs,
                rhs,
            } => {
                let id = result()?;
                let expression = self.compare(*predicate, *lhs, *rhs)?;
                emit(out, format_args!("      v{id} = {expression};\n"));
            }
            Op::Select { condition, yes, no } => {
                let id = result()?;
                emit(
                    out,
                    format_args!(
                        "      v{id} = {} ? {} : {};\n",
                        self.value(*condition)?,
                        self.value(*yes)?,
                        self.value(*no)?
                    ),
                );
            }
            Op::Phi(_) => {}
            Op::Extract { aggregate, indices } => {
                let id = result()?;
                let mut expression = self.value(*aggregate)?;
                for index in indices {
                    write!(expression, ".f{index}").expect("String write");
                }
                emit(out, format_args!("      v{id} = {expression};\n"));
            }
            Op::Call { opcode, args } => self.call(out, instruction.result, *opcode, args)?,
            Op::Gep { pointer, indices } => {
                let id = result()?;
                let (_, base, count) = self
                    .globals
                    .iter()
                    .find(|(global, _, _)| global == pointer)
                    .ok_or(unsupported("GEP must identify threadgroup array"))?;
                if indices.len() != 2 || self.immediate(indices[0])? != 0 {
                    return Err(unsupported("threadgroup GEP shape"));
                }
                let index = self.value(indices[1])?;
                emit(
                    out,
                    format_args!(
                        "      if ({index} >= {count}u) {{ valid = false; v{id} = {base}u; }} else {{ v{id} = {base}u + {index}; }}\n"
                    ),
                );
            }
            Op::Load { pointer } => {
                let id = result()?;
                let index = self.value(*pointer)?;
                if self.shared_words == 0 {
                    return Err(unsupported("non-threadgroup load"));
                }
                emit(
                    out,
                    format_args!(
                        "      if ({index} < {}u) v{id} = atomic_load_explicit(&shared_words[{index}], memory_order_relaxed); else valid = false;\n",
                        self.shared_words
                    ),
                );
            }
            Op::Store { pointer, value } => {
                let index = self.value(*pointer)?;
                let word = self.value(*value)?;
                if self.shared_words == 0 {
                    return Err(unsupported("non-threadgroup store"));
                }
                emit(
                    out,
                    format_args!(
                        "      if ({index} < {}u) atomic_store_explicit(&shared_words[{index}], {word}, memory_order_relaxed); else valid = false;\n",
                        self.shared_words
                    ),
                );
            }
            Op::Branch(target) => self.edge(out, block, *target)?,
            Op::CondBranch { condition, yes, no } => {
                emit(
                    out,
                    format_args!("      if ({}) {{\n", self.value(*condition)?),
                );
                self.edge(out, block, *yes)?;
                out.push_str("      } else {\n");
                self.edge(out, block, *no)?;
                out.push_str("      }\n");
            }
            Op::Switch {
                value,
                default,
                cases,
            } => {
                emit(
                    out,
                    format_args!("      switch ({}) {{\n", self.value(*value)?),
                );
                for (constant, target) in cases {
                    emit(
                        out,
                        format_args!("      case {}:\n", self.value(*constant)?),
                    );
                    self.edge(out, block, *target)?;
                    out.push_str("        break;\n");
                }
                out.push_str("      default:\n");
                self.edge(out, block, *default)?;
                out.push_str("        break;\n      }\n");
            }
            Op::Return => out.push_str("      done = true;\n"),
            Op::Unreachable => out.push_str("      valid = false; done = true;\n"),
        }
        Ok(())
    }

    fn body(&self, out: &mut String) -> Result<(), Error> {
        out.push_str("  bool valid = true; bool done = false; uint pc = 0u;\n");
        for block in &self.module.blocks {
            for instruction in &block.instructions {
                if let Some(id) = instruction.result {
                    let ty = self.type_of(id)?;
                    emit(out, format_args!("  {ty} v{id}{{}};\n"));
                }
            }
        }
        emit(
            out,
            format_args!(
                "  for (uint step = 0u; step < {MAX_TRANSITIONS}u && !done; ++step) {{\n    switch (pc) {{\n"
            ),
        );
        for (index, block) in self.module.blocks.iter().enumerate() {
            emit(out, format_args!("    case {index}u: {{\n"));
            for instruction in &block.instructions {
                self.instruction(out, index, instruction)?;
            }
            out.push_str("      break;\n    }\n");
            if out.len() > MAX_SOURCE {
                return Err(Error::Limit("generated MSL size"));
            }
        }
        out.push_str("    default: valid = false; done = true; break;\n    }\n  }\n  if (!done) valid = false;\n");
        Ok(())
    }
}

/// Lower the admitted one-dimensional compute profile to the existing
/// `NativeCompute::run_guest_dispatch` ABI. The runtime validates SIMD width,
/// threadgroup width, and resource bounds, discarding staged UAVs on a fault.
/// The caller must preflight the actual bindings and grid through `interp::dispatch`
/// before executing this trusted source. CPU preflight checks memory hazards,
/// initialized threadgroup words, and concrete control-flow termination.
pub fn compile(module: &Module) -> Result<String, Error> {
    validate::validate(module)?;
    if module.stage != Stage::Compute
        || module.threads[1..] != [1, 1]
        || !module.threads[0].is_multiple_of(32)
    {
        return Err(unsupported("native compute group dimensions"));
    }
    if module
        .resources
        .iter()
        .any(|resource| resource.shape == 2 && resource.class < 2)
    {
        return Err(unsupported("use a native image ABI for textures"));
    }
    let lower = Lower::new(module, "Dx")?;
    let mut source = HEADER.to_owned();
    if uses_fma(module) {
        source.push_str(FMA_HEADER);
    }
    lower.structures(&mut source)?;
    source.push_str("kernel void xenora_compute(device const uint* cb [[buffer(0)]],\n");
    for slot in 0..4 {
        emit(
            &mut source,
            format_args!("  device const uint* srv{slot} [[buffer({})]],\n", slot + 1),
        );
    }
    for slot in 0..4 {
        emit(
            &mut source,
            format_args!("  device uint* uav{slot} [[buffer({})]],\n", slot + 5),
        );
    }
    source.push_str("  device const uint* parameters [[buffer(9)]], device atomic_uint* fault [[buffer(10)]],\n  uint3 tid [[thread_position_in_grid]], uint3 gid [[threadgroup_position_in_grid]],\n  uint3 lid [[thread_position_in_threadgroup]], uint3 group_size [[threads_per_threadgroup]],\n  uint lane [[thread_index_in_simdgroup]], uint simd_width [[threads_per_simdgroup]]) {\n");
    let group = module.threads[0];
    emit(
        &mut source,
        format_args!(
            "  if (parameters[3] != {group}u || any(group_size != uint3({group}u,1u,1u)) || simd_width != 32u) {{ atomic_fetch_or_explicit(fault, 1u, memory_order_relaxed); return; }}\n"
        ),
    );
    if lower.shared_words != 0 {
        let words = lower.shared_words;
        emit(
            &mut source,
            format_args!(
                "  threadgroup atomic_uint shared_words[{words}];\n  for (uint i=lid.x; i<{words}u; i+={group}u) atomic_store_explicit(&shared_words[i], 0u, memory_order_relaxed);\n  threadgroup_barrier(mem_flags::mem_threadgroup);\n"
            ),
        );
    }
    lower.body(&mut source)?;
    source
        .push_str("  if (!valid) atomic_fetch_or_explicit(fault, 1u, memory_order_relaxed);\n}\n");
    if source.len() > MAX_SOURCE {
        return Err(Error::Limit("generated MSL size"));
    }
    Ok(source)
}

/// Lower the admitted one-triangle raster profile. Slot zero is clip-space
/// float4, slot one is auxiliary float4 (also available as a vertex CBV).
/// Callers preflight concrete inputs with the CPU raster reference.
pub fn compile_raster(vertex: &Module, pixel: &Module) -> Result<String, Error> {
    validate::validate(vertex)?;
    validate::validate(pixel)?;
    if vertex.stage != Stage::Vertex || pixel.stage != Stage::Pixel {
        return Err(Error::InvalidDxil("raster stage pair"));
    }
    let vs = Lower::new(vertex, "Vs")?;
    let ps = Lower::new(pixel, "Ps")?;
    if vs.shared_words != 0 || ps.shared_words != 0 {
        return Err(unsupported("raster threadgroup memory"));
    }
    let mut source = HEADER.to_owned();
    if uses_fma(vertex) || uses_fma(pixel) {
        source.push_str(FMA_HEADER);
    }
    vs.structures(&mut source)?;
    ps.structures(&mut source)?;
    source.push_str("struct DxVertex { float4 position [[position]]; float4 varying [[center_perspective]]; };\nvertex DxVertex dxil_vertex(uint id [[vertex_id]], device const float4* positions [[buffer(0)]], device const float4* auxiliary [[buffer(1)]]) {\n  device const uint* cb = (device const uint*)auxiliary;\n  float4 position{}, varying{}; uint position_written = 0u, varying_written = 0u;\n");
    vs.body(&mut source)?;
    source.push_str("  valid = valid && position_written == 15u && varying_written == 15u && all(isfinite(position)) && all(isfinite(varying));\n  return valid ? DxVertex{position, varying} : DxVertex{float4(0.0f), float4(0.0f)};\n}\nfragment float4 dxil_fragment(DxVertex input [[stage_in]]");
    if pixel
        .resources
        .iter()
        .any(|resource| resource.class == 0 && resource.shape == 2)
    {
        source.push_str(", texture2d<float> tex [[texture(0)]]");
    }
    if pixel.resources.iter().any(|resource| resource.class == 3) {
        source.push_str(", sampler samp [[sampler(0)]]");
    }
    source.push_str(") {\n  float4 color{}; uint color_written = 0u; bool discarded = false;\n");
    ps.body(&mut source)?;
    source.push_str("  if (!valid || discarded || color_written != 15u || !all(isfinite(color))) discard_fragment();\n  return color;\n}\n");
    if source.len() > MAX_SOURCE {
        return Err(Error::Limit("generated MSL size"));
    }
    Ok(source)
}

/// Lower a single full one-dimensional group writing one RGBA8 texture through
/// `NativeCompute::run_words_typed_image_store`. The descriptor words are
/// supplied by that backend. Each output word is a diagnostic zero, and the
/// texture itself is read back to verify the work. As with the raster API, the
/// caller preflights the actual image and dispatch with the CPU reference.
pub fn compile_image_store(module: &Module) -> Result<String, Error> {
    validate::validate(module)?;
    if module.stage != Stage::Compute
        || module.threads[1..] != [1, 1]
        || !(32..=256).contains(&module.threads[0])
        || !module.threads[0].is_multiple_of(32)
        || module.resources.len() != 1
        || !module
            .resources
            .iter()
            .all(|resource| resource.class == 1 && resource.shape == 2 && resource.binding == 0)
    {
        return Err(unsupported("native image-store dispatch profile"));
    }
    let mut lower = Lower::new(module, "DxImage")?;
    lower.image_store = true;
    let group = module.threads[0];
    let mut source = HEADER.to_owned();
    if uses_fma(module) {
        source.push_str(FMA_HEADER);
    }
    lower.structures(&mut source)?;
    source.push_str("kernel void dxil_image_store(device const uint* descriptor [[buffer(0)]], device uint* output [[buffer(1)]], device atomic_uint* fault [[buffer(2)]], texture2d<float, access::write> image [[texture(0)]], uint3 tid [[thread_position_in_grid]], uint3 gid [[threadgroup_position_in_grid]], uint3 lid [[thread_position_in_threadgroup]], uint3 grid [[threads_per_grid]], uint3 group_size [[threads_per_threadgroup]], uint lane [[thread_index_in_simdgroup]], uint simd_width [[threads_per_simdgroup]]) {\n");
    emit(
        &mut source,
        format_args!(
            "  if (any(grid != uint3({group}u,1u,1u)) || any(group_size != grid) || simd_width != 32u) {{ atomic_fetch_or_explicit(fault, 1u, memory_order_relaxed); return; }}\n"
        ),
    );
    if lower.shared_words != 0 {
        let words = lower.shared_words;
        emit(
            &mut source,
            format_args!(
                "  threadgroup atomic_uint shared_words[{words}];\n  for (uint i=lid.x; i<{words}u; i+={group}u) atomic_store_explicit(&shared_words[i], 0u, memory_order_relaxed);\n  threadgroup_barrier(mem_flags::mem_threadgroup);\n"
            ),
        );
    }
    lower.body(&mut source)?;
    source.push_str("  if (!valid) atomic_fetch_or_explicit(fault, 1u, memory_order_relaxed);\n  else output[tid.x] = 0u;\n}\n");
    if source.len() > MAX_SOURCE {
        return Err(Error::Limit("generated MSL size"));
    }
    Ok(source)
}
