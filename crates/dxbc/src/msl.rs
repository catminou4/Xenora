// SPDX-License-Identifier: GPL-3.0-or-later
//! Original MSL generation for the bounded DXBC reference profile.
//!
//! The source is specialized to an exact word extent and threadgroup width.
//! Callers must first validate concrete inputs with the reference executor.

use std::fmt::Write;

use crate::DxbcError;
use crate::decode::{Instruction, Operand, OperandModifier, Shader, ShaderStage};
use crate::interp::{
    self, COMPUTE_SLOTS, LOOP_LIMIT, Layout, MAX_STEPS, SamplerLod, atomic_base_opcode, channels,
    declaration, direct_varying, error, integer_operands, literal_index, mask,
};

const HEADER: &str = r#"#include <metal_stdlib>
using namespace metal;
inline uint dxbc_ftoi(float v) {
    if (isnan(v)) return 0u;
    if (v >= 2147483648.0f) return 0x7fffffffu;
    if (v <= -2147483648.0f) return 0x80000000u;
    return as_type<uint>(int(v));
}
inline uint dxbc_ftou(float v) {
    if (isnan(v) || v <= 0.0f) return 0u;
    if (v >= 4294967296.0f) return 0xffffffffu;
    return uint(v);
}
inline uint dxbc_ubfe(uint width, uint offset, uint value) {
    offset &= 31u;
    width = min(width & 31u, 32u - offset);
    if (width == 0u) return 0u;
    return (value >> offset) & ((1u << width) - 1u);
}
inline uint dxbc_ibfe(uint width, uint offset, uint value) {
    width = min(width & 31u, 32u - (offset & 31u));
    if (width == 0u) return 0u;
    uint field = dxbc_ubfe(width, offset, value);
    return as_type<uint>(as_type<int>(field << (32u - width)) >> (32u - width));
}
inline uint dxbc_bfi(uint width, uint offset, uint insert, uint base) {
    offset &= 31u;
    width = min(width & 31u, 32u - offset);
    uint mask = ((1u << width) - 1u) << offset;
    return ((insert << offset) & mask) | (base & ~mask);
}
inline uint dxbc_f32tof16(uint value) {
    float f = as_type<float>(value);
    if (isnan(f)) return ((value >> 16u) & 0x8000u) | 0x7e00u;
    return uint(as_type<ushort>(half(f)));
}
inline uint dxbc_f16tof32(uint value) {
    half h = as_type<half>(ushort(value));
    if (isnan(h)) return ((value & 0x8000u) << 16u) | 0x7fc00000u;
    return as_type<uint>(float(h));
}
inline float3 dxbc_cube_direction(float3 direction) {
    uint3 bits = as_type<uint3>(direction);
    uint3 magnitude = bits & uint3(0x7fffffffu);
    uint maximum = max(magnitude.x, max(magnitude.y, magnitude.z));
    // D3D11.3 chooses Z, then Y, then X for equal absolute components.
    // Break only dominant-axis ties by one representable step towards zero.
    if (maximum > 0u && magnitude.x == maximum &&
        (magnitude.y == maximum || magnitude.z == maximum)) {
        bits.x = (bits.x & 0x80000000u) | (maximum - 1u);
    }
    if (maximum > 0u && magnitude.y == maximum && magnitude.z == maximum) {
        bits.y = (bits.y & 0x80000000u) | (maximum - 1u);
    }
    return as_type<float3>(bits);
}
// Normalize before computing the norm to avoid overflow in texel scaling
// or squared components, keeping the gradient calculation finite.
inline float dxbc_gradient_lod(float2 dx, float2 dy, float2 extent, thread bool& valid) {
    if (!all(isfinite(dx)) || !all(isfinite(dy))) { valid = false; return 0.0f; }
    float2 largest = max(abs(dx), abs(dy));
    float scale = max(largest.x, largest.y);
    if (scale == 0.0f) return -FLT_MAX;
    float rho = max(length((dx / scale) * extent), length((dy / scale) * extent));
    return log2(scale) + log2(rho);
}
inline uint4 dxbc_cb(device const uint* cb, ulong i, uint count, thread bool& valid) {
    if (i >= count) { valid = false; return uint4(0u); }
    return uint4(cb[i * 4], cb[i * 4 + 1], cb[i * 4 + 2], cb[i * 4 + 3]);
}
"#;

fn emit(source: &mut String, text: std::fmt::Arguments<'_>) {
    source.write_fmt(text).expect("String writes cannot fail");
}

fn component(index: usize) -> char {
    ['x', 'y', 'z', 'w'][index]
}

fn words(values: &[u32]) -> String {
    if values.len() == 1 {
        return format!("uint4({}u)", values[0]);
    }
    format!(
        "uint4({}u, {}u, {}u, {}u)",
        values[0], values[1], values[2], values[3]
    )
}

fn buffer_name(layout: &Layout, name: &str, slot: usize) -> String {
    if layout.compute_slots
        || matches!(name, "input" | "output") && layout.stage != ShaderStage::Compute
        || name == "cb" && (layout.stage == ShaderStage::Pixel || slot > 0)
    {
        format!("{name}_{slot}")
    } else {
        name.into()
    }
}

fn sample_name(name: &str, operand: &Operand) -> String {
    let slot = literal_index(operand, 0).expect("validated sampling slot");
    if slot == 0 {
        name.into()
    } else {
        format!("{name}_{slot}")
    }
}

fn read(
    instruction: &Instruction,
    operand: &Operand,
    layout: &Layout,
    integer: bool,
) -> Result<String, DxbcError> {
    let index = literal_index(operand, 0).unwrap_or(0);
    let raw = match operand.kind {
        0 => format!("r[{index}]"),
        1 => format!("v[{index}]"),
        2 => format!("o[{index}]"),
        4 => words(&operand.immediate),
        8 => {
            let slot = index;
            let index = &operand.indices[1];
            let immediate = index.immediate.unwrap_or(0);
            let vector = match &index.relative {
                Some(relative) => format!(
                    "{immediate}ul + ulong(({}).x)",
                    read(instruction, relative, layout, true)?
                ),
                None => format!("{immediate}ul"),
            };
            let cb = buffer_name(layout, "cb", slot);
            format!("dxbc_cb({cb}, {vector}, {}u, valid)", layout.cbv[slot])
        }
        32 => "uint4(tid, 0u)".into(),
        33 => "uint4(gid, 0u)".into(),
        34 => "uint4(lid, 0u)".into(),
        36 => "uint4(local_index, 0u, 0u, 0u)".into(),
        _ => return Err(error(instruction, "resource in numeric MSL operand")),
    };
    let swizzle: String = channels(operand).map(component).into_iter().collect();
    let selected = format!("({raw}).{swizzle}");
    let expression = if integer {
        match operand.modifier {
            OperandModifier::None => selected,
            OperandModifier::Neg => format!("(uint4(0u) - ({selected}))"),
            OperandModifier::Abs => format!("as_type<uint4>(abs(as_type<int4>({selected})))"),
            OperandModifier::AbsNeg => {
                format!("(uint4(0u) - as_type<uint4>(abs(as_type<int4>({selected}))))")
            }
        }
    } else {
        match operand.modifier {
            OperandModifier::None => selected,
            OperandModifier::Neg => format!("(({selected}) ^ uint4(0x80000000u))"),
            OperandModifier::Abs => format!("(({selected}) & uint4(0x7fffffffu))"),
            OperandModifier::AbsNeg => format!("(({selected}) | uint4(0x80000000u))"),
        }
    };
    Ok(expression)
}

fn destination(source: &mut String, instruction: &Instruction, operand: &Operand, value: &str) {
    if operand.kind == 13 {
        return;
    }
    if operand.kind == 12 {
        if instruction.controls & (1 << 13) != 0 {
            emit(
                source,
                format_args!(
                    "    depth_output = as_type<uint>(saturate(as_type<float>({value}.x)));\n"
                ),
            );
        } else {
            emit(source, format_args!("    depth_output = {value}.x;\n"));
        }
        return;
    }
    let index = literal_index(operand, 0).unwrap_or(0);
    let file = if operand.kind == 0 { "r" } else { "o" };
    for i in 0..4 {
        if mask(operand) & (1 << i) == 0 {
            continue;
        }
        let c = component(i);
        if instruction.controls & (1 << 13) != 0 {
            emit(
                source,
                format_args!(
                    "    {file}[{index}].{c} = as_type<uint>(saturate(as_type<float>({value}.{c})));\n"
                ),
            );
        } else {
            emit(
                source,
                format_args!("    {file}[{index}].{c} = {value}.{c};\n"),
            );
        }
    }
}

fn scalar(op: u16, x: &str, y: &str, z: &str, w: &str) -> Option<String> {
    let f = format!("as_type<float>({x})");
    let g = format!("as_type<float>({y})");
    let h = format!("as_type<float>({z})");
    let a = format!("as_type<int>({x})");
    let b = format!("as_type<int>({y})");
    let float_bits = |expression: String| format!("as_type<uint>({expression})");
    let cmp = |expression: String| format!("(({expression}) ? 0xffffffffu : 0u)");
    Some(match op {
        0 => float_bits(format!("{f} + {g}")),
        1 => format!("{x} & {y}"),
        14 => float_bits(format!("{f} / {g}")),
        24 => cmp(format!("{f} == {g}")),
        26 => float_bits(format!("fract({f})")),
        27 => format!("dxbc_ftoi({f})"),
        28 => format!("dxbc_ftou({f})"),
        29 => cmp(format!("{f} >= {g}")),
        30 => format!("{x} + {y}"),
        32 => cmp(format!("{x} == {y}")),
        33 => cmp(format!("{a} >= {b}")),
        34 => cmp(format!("{a} < {b}")),
        35 | 82 => format!("{x} * {y} + {z}"),
        36 => format!("as_type<uint>(max({a}, {b}))"),
        37 => format!("as_type<uint>(min({a}, {b}))"),
        39 => cmp(format!("{x} != {y}")),
        40 => format!("0u - {x}"),
        41 => format!("{x} << ({y} & 31u)"),
        42 => format!("as_type<uint>({a} >> ({y} & 31u))"),
        43 => float_bits(format!("float({a})")),
        49 => cmp(format!("{f} < {g}")),
        50 => float_bits(format!("fma({f}, {g}, {h})")),
        51 => float_bits(format!("fmin({f}, {g})")),
        52 => float_bits(format!("fmax({f}, {g})")),
        54 => x.into(),
        55 => format!("({x} != 0u ? {y} : {z})"),
        56 => float_bits(format!("{f} * {g}")),
        57 => cmp(format!("{f} != {g}")),
        59 => format!("~{x}"),
        60 => format!("{x} | {y}"),
        64 => float_bits(format!("rint({f})")),
        65 => float_bits(format!("floor({f})")),
        66 => float_bits(format!("ceil({f})")),
        67 => float_bits(format!("trunc({f})")),
        68 => float_bits(format!("1.0f / sqrt({f})")),
        75 => float_bits(format!("sqrt({f})")),
        79 => cmp(format!("{x} < {y}")),
        80 => cmp(format!("{x} >= {y}")),
        83 => format!("max({x}, {y})"),
        84 => format!("min({x}, {y})"),
        85 => format!("{x} >> ({y} & 31u)"),
        86 => float_bits(format!("float({x})")),
        87 => format!("{x} ^ {y}"),
        129 => float_bits(format!("1.0f / {f}")),
        130 => format!("dxbc_f32tof16({x})"),
        131 => format!("dxbc_f16tof32({x})"),
        134 => format!("popcount({x})"),
        135 => format!("({x} == 0u ? 0xffffffffu : clz({x}))"),
        136 => format!("({x} == 0u ? 0xffffffffu : ctz({x}))"),
        138 => format!("dxbc_ubfe({x}, {y}, {z})"),
        139 => format!("dxbc_ibfe({x}, {y}, {z})"),
        140 => format!("dxbc_bfi({x}, {y}, {z}, {w})"),
        141 => format!("reverse_bits({x})"),
        _ => return None,
    })
}

fn operand_variable(
    source: &mut String,
    instruction: &Instruction,
    layout: &Layout,
    index: usize,
    name: &str,
    integer: bool,
) -> Result<(), DxbcError> {
    let expression = read(instruction, &instruction.operands[index], layout, integer)?;
    emit(source, format_args!("    uint4 {name} = {expression};\n"));
    Ok(())
}

fn condition(instruction: &Instruction, layout: &Layout) -> Result<String, DxbcError> {
    let expression = read(instruction, &instruction.operands[0], layout, true)?;
    let compare = if instruction.controls & (1 << 18) != 0 {
        "!="
    } else {
        "=="
    };
    Ok(format!("({expression}).x {compare} 0u"))
}

fn raw_bounds(source: &mut String, words: usize, address: &str) {
    emit(
        source,
        format_args!(
            "    if (({address} & 3u) != 0u || {address} / 4u >= {}u) valid = false;\n",
            words
        ),
    );
}

// The compute profile reserves a disjoint word window for each lane and raw
// UAV. The independent pixel preflight instead proves concrete ownership.
fn raw_uav_bounds(source: &mut String, layout: &Layout, slot: usize, words: usize, address: &str) {
    raw_bounds(source, words, address);
    if layout.stage == ShaderStage::Compute {
        emit(
            source,
            format_args!(
                "    if ({address} / 4u / {}u != lane_index) valid = false;\n",
                layout.raw_uav_words_per_lane[slot]
            ),
        );
    }
}

// SM5 multiword stores use a contiguous low-component mask. Validate every
// destination first so a fault cannot leave a partially emitted store.
fn store_offsets(
    source: &mut String,
    base: &str,
    width: usize,
    mut bounds: impl FnMut(&mut String, usize, &str),
) {
    for i in 0..width {
        let offset = i * 4;
        let address = format!("addr_{i}");
        emit(
            source,
            format_args!(
                "    if ({base} > 0xffffffffu - {offset}u) valid = false;\n    uint {address} = {base} + {offset}u;\n"
            ),
        );
        bounds(source, i, &address);
    }
}

fn structured_bounds(
    source: &mut String,
    stride: usize,
    words: usize,
    index: &str,
    offset: &str,
    address: &str,
) {
    let records = words / (stride / 4);
    emit(
        source,
        format_args!(
            "    if ({index} >= {records}u || ({offset} & 3u) != 0u || {offset} >= {stride}u) valid = false;\n    uint {address} = {index} * {}u + {offset} / 4u;\n",
            stride / 4
        ),
    );
}

fn atomic_msl(
    source: &mut String,
    instruction: &Instruction,
    layout: &Layout,
    uav_words: [usize; COMPUTE_SLOTS],
) -> Result<(), DxbcError> {
    let op = instruction.opcode;
    let returning = op >= 180;
    let operation = atomic_base_opcode(op);
    let resource_index = usize::from(returning);
    let resource = &instruction.operands[resource_index];
    operand_variable(source, instruction, layout, resource_index + 1, "a", true)?;
    operand_variable(source, instruction, layout, resource_index + 2, "b", true)?;
    let stride = layout.structured_stride(resource);
    let (address_space, pointer) = if resource.kind == 31 {
        let region = layout.tgsm_region(resource);
        if stride == 0 {
            raw_bounds(source, region.words, "a.x");
            source.push_str("    uint word = a.x / 4u;\n");
        } else {
            structured_bounds(source, stride, region.words, "a.x", "a.y", "word");
        }
        ("threadgroup", format!("&tgsm[{}u + word]", region.base))
    } else {
        let slot = literal_index(resource, 0).expect("validated UAV slot");
        let output = buffer_name(layout, "output", slot);
        if stride == 0 {
            raw_uav_bounds(source, layout, slot, uav_words[slot], "a.x");
            source.push_str("    uint word = a.x / 4u;\n");
        } else {
            if layout.stage == ShaderStage::Compute {
                source.push_str("    if (a.x != lane_index) valid = false;\n");
            }
            structured_bounds(source, stride, uav_words[slot], "a.x", "a.y", "word");
        }
        if layout.stage == ShaderStage::Compute {
            emit(
                source,
                format_args!("    if (valid) written_mask |= {}u;\n", 1u32 << slot),
            );
        }
        ("device", format!("(device atomic_uint*)&{output}[word]"))
    };
    source.push_str("    uint old = 0u;\n");
    if operation == 172 {
        operand_variable(source, instruction, layout, resource_index + 3, "c", true)?;
        // Retry spurious weak failures only; a value mismatch returns the
        // observed word. Bound the retry exactly as for nonreturning CAS.
        emit(
            source,
            format_args!(
                "    if (valid) {{\n      uint expected = b.x;\n      uint attempts = 0u;\n      while (!atomic_compare_exchange_weak_explicit({pointer}, &expected, c.x, memory_order_relaxed, memory_order_relaxed) && expected == b.x) {{\n        if (++attempts == 256u) {{ valid = false; break; }}\n      }}\n      old = expected;\n    }}\n"
            ),
        );
    } else {
        let function = match operation {
            169 => "atomic_fetch_and_explicit",
            170 => "atomic_fetch_or_explicit",
            171 => "atomic_fetch_xor_explicit",
            173 => "atomic_fetch_add_explicit",
            174 | 176 => "atomic_fetch_max_explicit",
            175 | 177 => "atomic_fetch_min_explicit",
            184 => "atomic_exchange_explicit",
            _ => unreachable!("validated atomic opcode"),
        };
        if matches!(operation, 174 | 175) {
            emit(
                source,
                format_args!(
                    "    if (valid) old = as_type<uint>({function}(({address_space} atomic_int*)({pointer}), as_type<int>(b.x), memory_order_relaxed));\n"
                ),
            );
        } else {
            emit(
                source,
                format_args!(
                    "    if (valid) old = {function}({pointer}, b.x, memory_order_relaxed);\n"
                ),
            );
        }
    }
    if returning {
        source.push_str("    uint4 result(old);\n");
        destination(source, instruction, &instruction.operands[0], "result");
    }
    Ok(())
}

/// Emit the established declared-input derivative path, also used when
/// an optional computed sample does not need actual helper execution.
fn direct_derivative(
    source: &mut String,
    instruction: &Instruction,
    layout: &Layout,
    name: &str,
) -> Result<(), DxbcError> {
    let op = instruction.opcode;
    operand_variable(source, instruction, layout, 1, "a", false)?;
    let register =
        literal_index(&instruction.operands[1], 0).expect("validated derivative register");
    let horizontal = matches!(op, 11 | 122 | 123);
    let coarse = matches!(op, 122 | 124);
    if layout.interpolation[register] == 2 {
        // Fragment position.w is reciprocal clip w. The
        // product of that value and a perspective varying
        // is affine in screen coordinates, as is 1/w.
        // Reconstruct the requested pair using those two
        // affine planes rather than reading helper lanes
        // via quad shuffles (which may be inactive).
        let offset = match (horizontal, coarse) {
            (true, true) | (false, true) => "-float2(uint2(in.position.xy) & 1u)",
            (true, false) => "float2(-float(uint(in.position.x) & 1u), 0.0f)",
            (false, false) => "float2(0.0f, -float(uint(in.position.y) & 1u))",
        };
        let step = if horizontal {
            "float2(1.0f, 0.0f)"
        } else {
            "float2(0.0f, 1.0f)"
        };
        emit(
            source,
            format_args!(
                "    float w = in.position.w;\n    float4 numerator = as_type<float4>(a) * w;\n    float4 nx = dfdx(numerator), ny = dfdy(numerator);\n    float wx = dfdx(w), wy = dfdy(w);\n    float2 p = {offset}, q = p + {step};\n    float4 first = (numerator + nx*p.x + ny*p.y) / (w + wx*p.x + wy*p.y);\n    float4 second = (numerator + nx*q.x + ny*q.y) / (w + wx*q.x + wy*q.y);\n    uint4 {name} = as_type<uint4>(second - first);\n"
            ),
        );
    } else {
        // Affine slopes are equal for both rows/columns.
        let function = if horizontal { "dfdx" } else { "dfdy" };
        emit(
            source,
            format_args!("    uint4 {name} = as_type<uint4>({function}(as_type<float4>(a)));\n"),
        );
    }
    Ok(())
}

fn lower(
    shader: &Shader,
    layout: &Layout,
    source: &mut String,
    structured_words: [usize; COMPUTE_SLOTS],
    uav_words: [usize; COMPUTE_SLOTS],
    explicit_lod: bool,
    sampler_lod: &[SamplerLod; COMPUTE_SLOTS],
) -> Result<(), DxbcError> {
    let declarations = shader
        .instructions
        .iter()
        .take_while(|instruction| declaration(instruction.opcode))
        .count();
    emit(source, format_args!("  steps = {declarations}u;\n"));
    let quad_end = if layout.quad_replay {
        shader
            .instructions
            .iter()
            .enumerate()
            .rfind(|(pc, ins)| matches!(ins.opcode, 11 | 12 | 122..=125) || layout.affine_lod[*pc])
            .map(|(pc, _)| pc)
    } else {
        None
    };
    let mut loops = Vec::new();
    for (pc, instruction) in shader.instructions.iter().enumerate() {
        let op = instruction.opcode;
        if declaration(op) {
            continue;
        }
        // Endloop is counted by the loop increment, including when a guest
        // continue transfers there. Else and endif count only the path that
        // reaches their closing brace. A fault never skips a group barrier.
        if op != 22 {
            emit(
                source,
                format_args!("  if (++steps > {MAX_STEPS}u) valid = false;\n"),
            );
        }
        let replay = quad_end.is_some_and(|end| pc <= end);
        let derivative = matches!(op, 11 | 12 | 122..=125);
        let quad_operation = replay && (derivative || layout.affine_lod[pc]);
        let direct = if quad_operation {
            direct_varying(&instruction.operands[1], layout)
        } else {
            None
        };
        if replay {
            emit(
                source,
                format_args!(
                    "  {{\n  uint first_lane = {pc}u < quad_limit ? 0u : quad_lane;\n  uint end_lane = {pc}u < quad_limit ? 4u : quad_lane + 1u;\n"
                ),
            );
            if quad_operation {
                if derivative && direct.is_some() {
                    direct_derivative(source, instruction, layout, "direct_result")?;
                } else if layout.affine_lod[pc] && matches!(direct, Some(1 | 4)) {
                    let tex = sample_name("tex", &instruction.operands[2]);
                    let coord = read(instruction, &instruction.operands[1], layout, false)?;
                    // A direct affine input does not require prefix replay.
                    // Evaluate its slope outside the synthetic invocation loop.
                    let mip_condition = if op == 69 {
                        format!(" && {tex}.get_num_mip_levels() > 1u")
                    } else {
                        String::new()
                    };
                    emit(
                        source,
                        format_args!(
                            "    float4 direct_coord = as_type<float4>({coord});\n    float direct_lod = 0.0f;\n    if (quad_limit == 0u{mip_condition}) direct_lod = dxbc_gradient_lod(dfdx(direct_coord).xy, dfdy(direct_coord).xy, float2({tex}.get_width(), {tex}.get_height()), valid);\n"
                        ),
                    );
                }
                // Snapshot operands before any of the four writes, including
                // when the destination aliases the derivative source.
                source.push_str("  float4 quad_source[4] = {};\n  for (uint lane = first_lane; lane < end_lane; ++lane) {\n    thread uint4* v = quad_v[lane];\n    thread uint4* r = quad_r[lane];\n    thread uint4* o = quad_o[lane];\n");
                let value = read(instruction, &instruction.operands[1], layout, false)?;
                emit(
                    source,
                    format_args!("    quad_source[lane] = as_type<float4>({value});\n  }}\n"),
                );
            }
            source.push_str("  for (uint lane = first_lane; lane < end_lane; ++lane) {\n    thread uint4* v = quad_v[lane];\n    thread uint4* r = quad_r[lane];\n    thread uint4* o = quad_o[lane];\n");
            if layout.depth_output {
                source.push_str("    thread uint& depth_output = quad_depth[lane];\n");
            }
        }
        match op {
            31 => {
                let test = condition(instruction, layout)?;
                emit(source, format_args!("  if ({test}) {{\n"));
            }
            18 => source.push_str("  } else {\n"),
            21 => source.push_str("  }\n"),
            48 => {
                loops.push(pc);
                emit(
                    source,
                    format_args!(
                        "  {{ uint loop_{pc} = 0u;\n  for (; loop_{pc} < {LOOP_LIMIT}u && valid && steps <= {MAX_STEPS}u; ++loop_{pc}, ++steps) {{\n"
                    ),
                );
            }
            22 => {
                let start = loops
                    .pop()
                    .ok_or_else(|| error(instruction, "missing loop start"))?;
                emit(
                    source,
                    format_args!(
                        "  }}\n  if (loop_{start} == {LOOP_LIMIT}u || steps > {MAX_STEPS}u) valid = false;\n  }}\n"
                    ),
                );
            }
            2 => source.push_str("  break;\n"),
            3 => {
                let test = condition(instruction, layout)?;
                emit(source, format_args!("  if ({test}) break;\n"));
            }
            7 => source.push_str("  continue;\n"),
            8 => {
                let test = condition(instruction, layout)?;
                emit(source, format_args!("  if ({test}) continue;\n"));
            }
            13 => {
                let test = condition(instruction, layout)?;
                emit(source, format_args!("  if ({test}) discard_fragment();\n"));
            }
            62 => {}
            190 => {
                let flags = if instruction.controls & 0x6000 != 0 {
                    "mem_flags::mem_threadgroup | mem_flags::mem_device"
                } else {
                    "mem_flags::mem_threadgroup"
                };
                emit(source, format_args!("  threadgroup_barrier({flags});\n"));
            }
            _ => {
                // All ordinary instructions have scoped intermediate values.
                // A fault suppresses memory operations but leaves top-level barriers reachable.
                source.push_str("  {\n");
                match op {
                    58 => {}
                    11 | 12 | 122..=125 => {
                        if replay {
                            let (first, second) = match op {
                                122 => ("0u", "1u"),
                                124 => ("0u", "2u"),
                                11 | 123 => ("lane & 2u", "(lane & 2u) + 1u"),
                                _ => ("lane & 1u", "(lane & 1u) + 2u"),
                            };
                            let result = format!(
                                "as_type<uint4>(quad_source[{second}] - quad_source[{first}])"
                            );
                            let result = if direct.is_some() {
                                format!("quad_limit == 0u ? direct_result : {result}")
                            } else {
                                result
                            };
                            emit(source, format_args!("    uint4 result = {result};\n"));
                        } else {
                            direct_derivative(source, instruction, layout, "result")?;
                        }
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    45 => {
                        // Bound typed-buffer elements are canonical DWORD4
                        // snapshots, prepared in the declared return type.
                        operand_variable(source, instruction, layout, 1, "a", true)?;
                        let resource = &instruction.operands[2];
                        let slot = literal_index(resource, 0).expect("validated typed SRV slot");
                        let input = buffer_name(layout, "input", slot);
                        let elements = structured_words[slot] / 4;
                        emit(
                            source,
                            format_args!(
                                "    uint4 result(0u);\n    if (a.x >= {elements}u) valid = false;\n"
                            ),
                        );
                        for i in 0..4 {
                            if mask(&instruction.operands[0]) & (1 << i) != 0 {
                                let c = component(i);
                                let offset = channels(resource)[i];
                                emit(
                                    source,
                                    format_args!(
                                        "    if (valid) result.{c} = {input}[a.x * 4u + {offset}u];\n"
                                    ),
                                );
                            }
                        }
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    70 | 71 => {
                        operand_variable(source, instruction, layout, 1, "a", false)?;
                        operand_variable(source, instruction, layout, 4, "reference", false)?;
                        let level = if op == 71 { ", level(0.0f)" } else { "" };
                        let tex = sample_name("tex", &instruction.operands[2]);
                        let samp = sample_name("samp", &instruction.operands[3]);
                        emit(
                            source,
                            format_args!(
                                "    uint4 result(as_type<uint>({tex}.sample_compare({samp}, as_type<float4>(a).xy, as_type<float>(reference.x){level})));\n"
                            ),
                        );
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    69 | 72..=74 => {
                        operand_variable(source, instruction, layout, 1, "a", false)?;
                        let sampler_slot = literal_index(&instruction.operands[3], 0)
                            .expect("validated sampler slot");
                        let control = sampler_lod[sampler_slot];
                        let constant =
                            |value: f32| format!("as_type<float>(0x{:08x}u)", value.to_bits());
                        let level = match op {
                            72 => {
                                operand_variable(source, instruction, layout, 4, "lod", false)?;
                                if explicit_lod {
                                    source.push_str("    if (!isfinite(as_type<float>(lod.x))) valid = false;\n");
                                    if control == SamplerLod::default() {
                                        ", level(as_type<float>(lod.x))".to_string()
                                    } else {
                                        format!(
                                            ", level(clamp(as_type<float>(lod.x) + {}, {}, {}))",
                                            constant(control.bias),
                                            constant(control.minimum),
                                            constant(control.maximum)
                                        )
                                    }
                                } else {
                                    source.push_str(
                                        "    if (as_type<float>(lod.x) != 0.0f) valid = false;\n",
                                    );
                                    ", level(0.0f)".to_string()
                                }
                            }
                            73 => {
                                operand_variable(source, instruction, layout, 4, "dx", false)?;
                                operand_variable(source, instruction, layout, 5, "dy", false)?;
                                if layout.stage != ShaderStage::Pixel {
                                    // Explicit gradients require no fragment-quad state.
                                    // The reference profile uses isotropic LOD and the
                                    // same sampler bias/clamp as explicit levels.
                                    let tex = sample_name("tex", &instruction.operands[2]);
                                    emit(
                                        source,
                                        format_args!(
                                            "    float explicit_gradient_lod = dxbc_gradient_lod(as_type<float4>(dx).xy, as_type<float4>(dy).xy, float2({tex}.get_width(), {tex}.get_height()), valid);\n"
                                        ),
                                    );
                                    format!(
                                        ", level(clamp(explicit_gradient_lod + {}, {}, {}))",
                                        constant(control.bias),
                                        constant(control.minimum),
                                        constant(control.maximum)
                                    )
                                } else if control.bias == 0.0 {
                                    ", gradient2d(as_type<float4>(dx).xy, as_type<float4>(dy).xy)"
                                        .to_string()
                                } else {
                                    let scale = constant(control.bias.exp2());
                                    format!(
                                        ", gradient2d(as_type<float4>(dx).xy * {scale}, as_type<float4>(dy).xy * {scale})"
                                    )
                                }
                            }
                            69 | 74 if quad_operation => {
                                let tex = sample_name("tex", &instruction.operands[2]);
                                // Single-mip plain samples skip gradient validation in
                                // the reference profile. Biased samples always use it.
                                let lod = if op == 69 {
                                    format!(
                                        "{tex}.get_num_mip_levels() == 1u ? 0.0f : dxbc_gradient_lod(dx, dy, extent, valid)"
                                    )
                                } else {
                                    "dxbc_gradient_lod(dx, dy, extent, valid)".into()
                                };
                                let lod = if matches!(direct, Some(1 | 4)) {
                                    format!("quad_limit == 0u ? direct_lod : ({lod})")
                                } else {
                                    lod
                                };
                                emit(
                                    source,
                                    format_args!(
                                        "    float2 extent = float2({tex}.get_width(), {tex}.get_height());\n    float2 dx = quad_source[1].xy - quad_source[0].xy;\n    float2 dy = quad_source[2].xy - quad_source[0].xy;\n    float quad_lod = {lod};\n"
                                    ),
                                );
                                if op == 74 {
                                    operand_variable(
                                        source,
                                        instruction,
                                        layout,
                                        4,
                                        "lod_bias",
                                        false,
                                    )?;
                                    source.push_str("    quad_lod = clamp(quad_lod + as_type<float>(lod_bias.x), -FLT_MAX, FLT_MAX);\n");
                                }
                                format!(
                                    ", level(clamp(quad_lod + {}, {}, {}))",
                                    constant(control.bias),
                                    constant(control.minimum),
                                    constant(control.maximum)
                                )
                            }
                            74 => {
                                operand_variable(
                                    source,
                                    instruction,
                                    layout,
                                    4,
                                    "lod_bias",
                                    false,
                                )?;
                                if control.bias == 0.0 {
                                    ", bias(as_type<float>(lod_bias.x))".to_string()
                                } else {
                                    format!(
                                        ", bias(as_type<float>(lod_bias.x) + {})",
                                        constant(control.bias)
                                    )
                                }
                            }
                            _ if control.bias != 0.0 => {
                                format!(", bias({})", constant(control.bias))
                            }
                            _ => String::new(),
                        };
                        let tex = sample_name("tex", &instruction.operands[2]);
                        let samp = sample_name("samp", &instruction.operands[3]);
                        let texture_slot = literal_index(&instruction.operands[2], 0)
                            .expect("validated texture slot");
                        let coordinate = match layout.textures[texture_slot] {
                            2 => "float2(as_type<float>(a.x), 0.5f)".into(),
                            3 => "as_type<float4>(a).xy".into(),
                            5 => "as_type<float4>(a).xyz".into(),
                            6 => "dxbc_cube_direction(as_type<float4>(a).xyz)".into(),
                            8 => format!(
                                "as_type<float4>(a).xy, uint(clamp(rint(as_type<float>(a.z)), 0.0f, float({tex}.get_array_size()-1u)))"
                            ),
                            _ => unreachable!(),
                        };
                        let swizzle: String = channels(&instruction.operands[2])
                            .map(component)
                            .into_iter()
                            .collect();
                        emit(
                            source,
                            format_args!(
                                "    uint4 result = as_type<uint4>({tex}.sample({samp}, {coordinate}{level})).{swizzle};\n"
                            ),
                        );
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    109 => {
                        operand_variable(source, instruction, layout, 1, "a", false)?;
                        let tex = sample_name("tex", &instruction.operands[2]);
                        let samp = sample_name("samp", &instruction.operands[3]);
                        let channel = component(channels(&instruction.operands[3])[0]);
                        let swizzle: String = channels(&instruction.operands[2])
                            .map(component)
                            .into_iter()
                            .collect();
                        emit(
                            source,
                            format_args!(
                                "    uint4 result = as_type<uint4>({tex}.gather({samp}, as_type<float4>(a).xy, int2(0), component::{channel})).{swizzle};\n"
                            ),
                        );
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    61 => {
                        operand_variable(source, instruction, layout, 1, "a", true)?;
                        let resource = &instruction.operands[2];
                        let tex = sample_name("tex", resource);
                        let slot = literal_index(resource, 0).expect("validated resinfo slot");
                        let dim = layout.textures[slot];
                        emit(
                            source,
                            format_args!(
                                "    uint4 dimensions(0u,0u,0u,{tex}.get_num_mip_levels());\n    if (a.x < dimensions.w) {{\n      dimensions.x = {tex}.get_width(a.x);\n"
                            ),
                        );
                        if dim != 2 {
                            emit(
                                source,
                                format_args!("      dimensions.y = {tex}.get_height(a.x);\n"),
                            );
                        }
                        if dim == 5 {
                            emit(
                                source,
                                format_args!("      dimensions.z = {tex}.get_depth(a.x);\n"),
                            );
                        }
                        if dim == 8 {
                            emit(
                                source,
                                format_args!("      dimensions.z = {tex}.get_array_size();\n"),
                            );
                        }
                        source.push_str("    }\n");
                        match instruction.controls {
                            0x1000 => source.push_str("    uint4 words = dimensions;\n"),
                            0x800 => {
                                source.push_str("    float4 values = float4(dimensions);\n    values.x = 1.0f / values.x;\n");
                                if dim != 2 {
                                    source.push_str("    values.y = 1.0f / values.y;\n");
                                }
                                if dim == 5 {
                                    source.push_str("    values.z = 1.0f / values.z;\n");
                                }
                                source.push_str("    uint4 words = as_type<uint4>(values);\n");
                            }
                            _ => source.push_str(
                                "    uint4 words = as_type<uint4>(float4(dimensions));\n",
                            ),
                        }
                        let swizzle: String =
                            channels(resource).map(component).into_iter().collect();
                        emit(
                            source,
                            format_args!("    uint4 result = words.{swizzle};\n"),
                        );
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    121 => {
                        let resource = &instruction.operands[1];
                        let slot = literal_index(resource, 0).expect("validated bufinfo slot");
                        let (len, raw) = if resource.kind == 7 {
                            (structured_words[slot], layout.raw_srv[slot])
                        } else {
                            (uav_words[slot], layout.raw_uav[slot])
                        };
                        let count = if resource.kind == 7 && layout.typed_srv[slot] != 0 {
                            len / 4
                        } else if raw {
                            len * 4
                        } else {
                            len / (layout.structured_stride(resource) / 4)
                        };
                        emit(source, format_args!("    uint4 result({count}u);\n"));
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    165 => {
                        operand_variable(source, instruction, layout, 1, "a", true)?;
                        source.push_str("    uint4 result = uint4(0u);\n");
                        let resource = &instruction.operands[2];
                        let slot = literal_index(resource, 0).expect("validated raw slot");
                        for i in 0..4 {
                            if mask(&instruction.operands[0]) & (1 << i) == 0 {
                                continue;
                            }
                            let c = component(i);
                            let offset = 4 * channels(resource)[i];
                            emit(
                                source,
                                format_args!(
                                    "    if (a.x > 0xffffffffu - {offset}u) valid = false;\n    uint addr_{c} = a.x + {offset}u;\n"
                                ),
                            );
                            match resource.kind {
                                31 => {
                                    let region = layout.tgsm_region(resource);
                                    raw_bounds(source, region.words, &format!("addr_{c}"));
                                    emit(
                                        source,
                                        format_args!(
                                            "    if (valid) result.{c} = atomic_load_explicit(&tgsm[{}u + addr_{c} / 4u], memory_order_relaxed);\n",
                                            region.base
                                        ),
                                    );
                                }
                                7 => {
                                    let input = buffer_name(layout, "input", slot);
                                    let words = structured_words[slot];
                                    emit(
                                        source,
                                        format_args!(
                                            "    if ((addr_{c} & 3u) != 0u || addr_{c} / 4u >= {words}u) valid = false;\n    if (valid) result.{c} = {input}[addr_{c} / 4u];\n"
                                        ),
                                    );
                                }
                                30 => {
                                    let output = buffer_name(layout, "output", slot);
                                    raw_uav_bounds(
                                        source,
                                        layout,
                                        slot,
                                        uav_words[slot],
                                        &format!("addr_{c}"),
                                    );
                                    emit(
                                        source,
                                        format_args!(
                                            "    if (valid) result.{c} = {output}[addr_{c} / 4u];\n"
                                        ),
                                    );
                                }
                                _ => unreachable!(),
                            }
                        }
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    166 => {
                        operand_variable(source, instruction, layout, 1, "a", true)?;
                        operand_variable(source, instruction, layout, 2, "b", true)?;
                        let resource = &instruction.operands[0];
                        let width = mask(resource).count_ones() as usize;
                        if resource.kind == 31 {
                            let region = layout.tgsm_region(resource);
                            store_offsets(source, "a.x", width, |source, _, address| {
                                raw_bounds(source, region.words, address);
                            });
                            for i in 0..width {
                                let c = component(i);
                                emit(
                                    source,
                                    format_args!(
                                        "    if (valid) atomic_store_explicit(&tgsm[{}u + addr_{i} / 4u], b.{c}, memory_order_relaxed);\n",
                                        region.base
                                    ),
                                );
                            }
                        } else {
                            let slot = literal_index(resource, 0).expect("validated UAV slot");
                            let output = buffer_name(layout, "output", slot);
                            store_offsets(source, "a.x", width, |source, _, address| {
                                raw_uav_bounds(source, layout, slot, uav_words[slot], address);
                            });
                            for i in 0..width {
                                let c = component(i);
                                emit(
                                    source,
                                    format_args!(
                                        "    if (valid) {output}[addr_{i} / 4u] = b.{c};\n"
                                    ),
                                );
                            }
                            if layout.stage == ShaderStage::Compute {
                                emit(
                                    source,
                                    format_args!(
                                        "    if (valid) written_mask |= {}u;\n",
                                        1u32 << slot
                                    ),
                                );
                            }
                        }
                    }
                    167 => {
                        operand_variable(source, instruction, layout, 1, "a", true)?;
                        operand_variable(source, instruction, layout, 2, "b", true)?;
                        let resource = &instruction.operands[3];
                        let slot = literal_index(resource, 0).expect("validated structured slot");
                        let stride = layout.structured_stride(resource);
                        let words = match resource.kind {
                            31 => layout.tgsm_region(resource).words,
                            30 => uav_words[slot],
                            _ => structured_words[slot],
                        };
                        if resource.kind == 30 && layout.stage == ShaderStage::Compute {
                            source.push_str("    if (a.x != lane_index) valid = false;\n");
                        }
                        source.push_str("    uint4 result = uint4(0u);\n");
                        for i in 0..4 {
                            if mask(&instruction.operands[0]) & (1 << i) == 0 {
                                continue;
                            }
                            let c = component(i);
                            let offset = 4 * channels(resource)[i];
                            if resource.kind != 31 && offset >= stride {
                                return Err(error(
                                    instruction,
                                    "structured component outside record",
                                ));
                            }
                            emit(
                                source,
                                format_args!(
                                    "    if (b.x > 0xffffffffu - {offset}u) valid = false;\n    uint offset_{c} = b.x + {offset}u;\n"
                                ),
                            );
                            structured_bounds(
                                source,
                                stride,
                                words,
                                "a.x",
                                &format!("offset_{c}"),
                                &format!("word_{c}"),
                            );
                            let value = match resource.kind {
                                31 => format!(
                                    "atomic_load_explicit(&tgsm[{}u + word_{c}], memory_order_relaxed)",
                                    layout.tgsm_region(resource).base
                                ),
                                30 => format!("{}[word_{c}]", buffer_name(layout, "output", slot)),
                                _ => format!("{}[word_{c}]", buffer_name(layout, "input", slot)),
                            };
                            emit(
                                source,
                                format_args!("    if (valid) result.{c} = {value};\n"),
                            );
                        }
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    168 => {
                        operand_variable(source, instruction, layout, 1, "a", true)?;
                        operand_variable(source, instruction, layout, 2, "b", true)?;
                        operand_variable(source, instruction, layout, 3, "c", true)?;
                        let resource = &instruction.operands[0];
                        let width = mask(resource).count_ones() as usize;
                        if resource.kind == 31 {
                            let region = layout.tgsm_region(resource);
                            store_offsets(source, "b.x", width, |source, i, address| {
                                structured_bounds(
                                    source,
                                    region.stride,
                                    region.words,
                                    "a.x",
                                    address,
                                    &format!("word_{i}"),
                                );
                            });
                            for i in 0..width {
                                let channel = component(i);
                                emit(
                                    source,
                                    format_args!(
                                        "    if (valid) atomic_store_explicit(&tgsm[{}u + word_{i}], c.{channel}, memory_order_relaxed);\n",
                                        region.base
                                    ),
                                );
                            }
                        } else {
                            let slot = literal_index(resource, 0).expect("validated UAV slot");
                            let output = buffer_name(layout, "output", slot);
                            let stride = layout.structured_stride(resource);
                            if layout.stage == ShaderStage::Compute {
                                source.push_str("    if (a.x != lane_index) valid = false;\n");
                            }
                            store_offsets(source, "b.x", width, |source, i, address| {
                                structured_bounds(
                                    source,
                                    stride,
                                    uav_words[slot],
                                    "a.x",
                                    address,
                                    &format!("word_{i}"),
                                );
                            });
                            for i in 0..width {
                                let channel = component(i);
                                emit(
                                    source,
                                    format_args!(
                                        "    if (valid) {output}[word_{i}] = c.{channel};\n"
                                    ),
                                );
                            }
                            if layout.stage == ShaderStage::Compute {
                                emit(
                                    source,
                                    format_args!(
                                        "    if (valid) written_mask |= {}u;\n",
                                        1u32 << slot
                                    ),
                                );
                            }
                        }
                    }
                    178 | 179 => {
                        let slot = literal_index(&instruction.operands[1], 0)
                            .expect("validated counter slot");
                        let output = buffer_name(layout, "output", slot);
                        let index = uav_words[slot];
                        let operation = if op == 178 { "add" } else { "sub" };
                        let adjustment = if op == 178 { "" } else { " - 1u" };
                        emit(
                            source,
                            format_args!(
                                "    uint old = 0u;\n    if (valid) {{ old = atomic_fetch_{operation}_explicit((device atomic_uint*)&{output}[{index}u], 1u, memory_order_relaxed){adjustment}; written_mask |= {}u; }}\n    uint4 result(old);\n",
                                1u32 << slot
                            ),
                        );
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                    169..=177 | 180..=189 => atomic_msl(source, instruction, layout, uav_words)?,
                    38 | 77 | 81 => {
                        operand_variable(source, instruction, layout, 2, "a", op != 77)?;
                        if op == 77 {
                            source.push_str("    uint4 high = as_type<uint4>(sin(as_type<float4>(a)));\n    uint4 low = as_type<uint4>(cos(as_type<float4>(a)));\n");
                        } else {
                            operand_variable(source, instruction, layout, 3, "b", true)?;
                            if op == 38 {
                                source.push_str("    ulong4 p = as_type<ulong4>(long4(as_type<int4>(a)) * long4(as_type<int4>(b)));\n");
                            } else {
                                source.push_str("    ulong4 p = ulong4(a) * ulong4(b);\n");
                            }
                            source.push_str(
                                "    uint4 high = uint4(p >> 32ul);\n    uint4 low = uint4(p);\n",
                            );
                        }
                        destination(source, instruction, &instruction.operands[0], "high");
                        destination(source, instruction, &instruction.operands[1], "low");
                    }
                    _ => {
                        // Evaluate all inputs before writes to preserve register aliasing.
                        for (i, name) in ["a", "b", "c", "d"]
                            .into_iter()
                            .enumerate()
                            .take(instruction.operands.len() - 1)
                        {
                            operand_variable(
                                source,
                                instruction,
                                layout,
                                i + 1,
                                name,
                                integer_operands(op),
                            )?;
                        }
                        if matches!(op, 15..=17) {
                            let suffix = match op {
                                15 => ".xy",
                                16 => ".xyz",
                                _ => "",
                            };
                            emit(
                                source,
                                format_args!(
                                    "    uint4 result(as_type<uint>(dot(as_type<float4>(a){suffix}, as_type<float4>(b){suffix})));\n"
                                ),
                            );
                        } else {
                            let mut expressions = Vec::new();
                            for i in 0..4 {
                                let comp = component(i);
                                let expression = scalar(
                                    op,
                                    &format!("a.{comp}"),
                                    &format!("b.{comp}"),
                                    &format!("c.{comp}"),
                                    &format!("d.{comp}"),
                                )
                                .ok_or_else(|| error(instruction, "unsupported MSL opcode"))?;
                                expressions.push(expression);
                            }
                            emit(
                                source,
                                format_args!("    uint4 result({});\n", expressions.join(", ")),
                            );
                        }
                        destination(source, instruction, &instruction.operands[0], "result");
                    }
                }
                source.push_str("  }\n");
            }
        }
        if replay {
            source.push_str("  }\n  }\n");
            if quad_end == Some(pc) {
                emit(
                    source,
                    format_args!(
                        "  for (uint i = 0u; i < {}u; ++i) r[i] = quad_r[quad_lane][i];\n  for (uint i = 0u; i < 9u; ++i) o[i] = quad_o[quad_lane][i];\n",
                        layout.temps.max(1)
                    ),
                );
                if layout.depth_output {
                    source.push_str("  depth_output = quad_depth[quad_lane];\n");
                }
            }
        }
    }
    Ok(())
}

fn registers(source: &mut String, layout: &Layout) {
    emit(
        source,
        format_args!(
            "  uint4 r[{}] = {{}};\n  uint4 o[9] = {{}};\n  uint steps = 0u;\n  bool valid = true;\n",
            layout.temps.max(1)
        ),
    );
}

// Compile the same straight-line instructions for four explicit invocations.
// MSL quad shuffle results from inactive lanes are undefined. Reconstruct the
// affine interpolation planes before replay, including uncovered helper pixels.
fn emit_quad_registers(source: &mut String, shader: &Shader, layout: &Layout) {
    emit(
        source,
        format_args!(
            "  uint4 quad_v[4][9] = {{}};\n  uint4 quad_r[4][{}] = {{}};\n  uint4 quad_o[4][9] = {{}};\n  uint2 parity = uint2(in.position.xy) & 1u;\n  uint quad_lane = parity.x + 2u * parity.y;\n",
            layout.temps.max(1)
        ),
    );
    if layout.depth_output {
        source.push_str("  uint quad_depth[4] = {};\n");
    }
    // The last instruction that really needs helper values depends on the
    // bound mip chain. Plain sample with one mip is a lane-local operation.
    // Resource dimensions are uniform across all fragment invocations.
    source.push_str("  uint quad_limit = 0u;\n  bool quad_replay_needed = false;\n");
    for (pc, instruction) in shader.instructions.iter().enumerate() {
        let derivative = matches!(instruction.opcode, 11 | 12 | 122..=125);
        if !derivative && !layout.affine_lod[pc] {
            continue;
        }
        let direct = direct_varying(&instruction.operands[1], layout);
        let replay_needed = if derivative {
            direct.is_none()
        } else {
            !matches!(direct, Some(1 | 4))
        };
        let flag = if replay_needed {
            " quad_replay_needed = true;"
        } else {
            ""
        };
        if instruction.opcode == 69 {
            let tex = sample_name("tex", &instruction.operands[2]);
            emit(
                source,
                format_args!(
                    "  if ({tex}.get_num_mip_levels() > 1u) {{ quad_limit = {}u;{flag} }}\n",
                    pc + 1
                ),
            );
        } else {
            emit(source, format_args!("  quad_limit = {}u;{flag}\n", pc + 1));
        }
    }
    source.push_str("  if (!quad_replay_needed) quad_limit = 0u;\n");
    source.push_str("  if (quad_limit != 0u) {\n");
    for (reg, &mode) in layout.interpolation.iter().enumerate() {
        if mode == 0 {
            continue;
        }
        source.push_str("  {\n");
        emit(
            source,
            format_args!("    float4 value = as_type<float4>(v[{reg}]);\n"),
        );
        match mode {
            1 => emit(
                source,
                format_args!(
                    "    for (uint lane = 0u; lane < 4u; ++lane) quad_v[lane][{reg}] = v[{reg}];\n"
                ),
            ),
            2 => emit(
                source,
                format_args!(
                    "    float w = in.position.w;\n    float4 numerator = value * w;\n    float4 nx = dfdx(numerator), ny = dfdy(numerator);\n    float wx = dfdx(w), wy = dfdy(w);\n    for (uint lane = 0u; lane < 4u; ++lane) {{\n      float2 p = float2(lane & 1u, lane >> 1u) - float2(parity);\n      quad_v[lane][{reg}] = as_type<uint4>((numerator + nx*p.x + ny*p.y) / (w + wx*p.x + wy*p.y));\n    }}\n"
                ),
            ),
            4 => emit(
                source,
                format_args!(
                    "    float4 dx = dfdx(value), dy = dfdy(value);\n    for (uint lane = 0u; lane < 4u; ++lane) {{\n      float2 p = float2(lane & 1u, lane >> 1u) - float2(parity);\n      quad_v[lane][{reg}] = as_type<uint4>(value + dx*p.x + dy*p.y);\n    }}\n"
                ),
            ),
            _ => unreachable!("validated interpolation mode"),
        }
        source.push_str("  }\n");
    }
    if let Some(reg) = layout.front_face {
        emit(
            source,
            format_args!(
                "  for (uint lane = 0u; lane < 4u; ++lane) quad_v[lane][{reg}] = v[{reg}];\n"
            ),
        );
    }
    source.push_str("  }\n  for (uint i = 0u; i < 9u; ++i) quad_v[quad_lane][i] = v[i];\n");
}

/// Translate a validated compute program for a complete one-dimensional dispatch.
/// The caller binds the same immutable input words at index zero and the
/// lane-owned output at index one, using the declared threadgroup width.
pub fn compute_msl(shader: &Shader, word_count: usize) -> Result<String, DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = interp::validate(shader)?;
    interp::validate_dispatch(&layout, word_count)?;
    compute_source(
        shader,
        &layout,
        [(word_count / layout.group) as u32, 1, 1],
        interp::slot_zero_extent(word_count),
        interp::slot_zero_extent(word_count),
        false,
        None,
    )
}

/// Translate the bound compute profile to an exact three-dimensional dispatch.
/// Bind distinct b0, t0 and initialized u0 buffers at Metal indices 0, 1
/// and 2. The host must supply buffers of the validated extents and first
/// execute the same snapshots through execute_compute_bound.
pub fn compute_msl_bound(
    shader: &Shader,
    constant_words: usize,
    structured_words: usize,
    uav_words: usize,
    groups: [u32; 3],
) -> Result<String, DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = interp::validate_with_profile(shader, true)?;
    interp::validate_bound_dispatch(&layout, constant_words, structured_words, uav_words, groups)?;
    compute_source(
        shader,
        &layout,
        groups,
        interp::slot_zero_extent(structured_words),
        interp::slot_zero_extent(uav_words),
        true,
        None,
    )
}

/// Translate the eight-slot compute profile. Constant buffers occupy Metal
/// indices 0..7, structured resources 8..15 and writable outputs 16..23.
pub fn compute_msl_slots(
    shader: &Shader,
    constant_words: [usize; COMPUTE_SLOTS],
    structured_words: [usize; COMPUTE_SLOTS],
    uav_words: [usize; COMPUTE_SLOTS],
    groups: [u32; 3],
) -> Result<String, DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = interp::validate_compute_slots(shader)?;
    interp::validate_slot_dispatch(&layout, constant_words, structured_words, uav_words, groups)?;
    compute_source(
        shader,
        &layout,
        groups,
        structured_words,
        uav_words,
        true,
        None,
    )
}

/// Translate the sampled eight-slot compute profile. The existing buffer
/// slots remain independent of Metal texture and sampler slots 0..7. The
/// host must preflight the concrete resources and use the same LOD controls.
pub fn compute_msl_slots_sampled(
    shader: &Shader,
    constant_words: [usize; COMPUTE_SLOTS],
    structured_words: [usize; COMPUTE_SLOTS],
    uav_words: [usize; COMPUTE_SLOTS],
    groups: [u32; 3],
    sampler_lod: &[SamplerLod; COMPUTE_SLOTS],
) -> Result<String, DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = interp::validate_compute_slots(shader)?;
    interp::validate_slot_dispatch(&layout, constant_words, structured_words, uav_words, groups)?;
    for control in sampler_lod {
        control.validate()?;
    }
    compute_source(
        shader,
        &layout,
        groups,
        structured_words,
        uav_words,
        true,
        Some(sampler_lod),
    )
}

/// Translate a single-invocation shader with trailing hidden counter DWORDs
/// in its `_opc` UAV apertures. The trailing words are inaccessible through
/// ordinary structured loads, stores and atomics.
pub fn compute_msl_counter_slots(
    shader: &Shader,
    constant_words: [usize; COMPUTE_SLOTS],
    structured_words: [usize; COMPUTE_SLOTS],
    packed_uav_words: [usize; COMPUTE_SLOTS],
    groups: [u32; 3],
) -> Result<String, DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = interp::validate_compute_slots(shader)?;
    let data_words = interp::validate_counter_dispatch(
        &layout,
        constant_words,
        structured_words,
        packed_uav_words,
        groups,
    )?;
    compute_source(
        shader,
        &layout,
        groups,
        structured_words,
        data_words,
        true,
        None,
    )
}

fn compute_source(
    shader: &Shader,
    layout: &Layout,
    groups: [u32; 3],
    structured_words: [usize; COMPUTE_SLOTS],
    uav_words: [usize; COMPUTE_SLOTS],
    bound: bool,
    sampling: Option<&[SamplerLod; COMPUTE_SLOTS]>,
) -> Result<String, DxbcError> {
    if sampling.is_none()
        && (layout.textures.iter().any(|&dimension| dimension != 0)
            || layout.samplers.iter().any(Option::is_some))
    {
        return Err(DxbcError::new(
            0,
            "sampled compute resources require explicit sampled aperture API",
        ));
    }
    let mut source = HEADER.to_string();
    let parameters = if layout.compute_slots {
        let mut parameters = Vec::new();
        for slot in 0..COMPUTE_SLOTS {
            parameters.push(format!("device const uint* cb_{slot} [[buffer({slot})]]"));
            parameters.push(format!(
                "device const uint* input_{slot} [[buffer({})]]",
                COMPUTE_SLOTS + slot
            ));
            parameters.push(format!(
                "device uint* output_{slot} [[buffer({})]]",
                2 * COMPUTE_SLOTS + slot
            ));
        }
        parameters.join(", ")
    } else if bound {
        "device const uint* cb [[buffer(0)]], device const uint* input [[buffer(1)]], device uint* output [[buffer(2)]]".into()
    } else {
        "device const uint* input [[buffer(0)]], device uint* output [[buffer(1)]]".into()
    };
    emit(
        &mut source,
        format_args!("kernel void dxbc_compute({parameters}"),
    );
    texture_parameters(&mut source, layout);
    source.push_str(", uint3 tid [[thread_position_in_grid]], uint3 gid [[threadgroup_position_in_grid]], uint3 lid [[thread_position_in_threadgroup]], uint3 grid [[threads_per_grid]], uint3 group_size [[threads_per_threadgroup]]) {\n");
    let extent: [u32; 3] = std::array::from_fn(|i| groups[i] * layout.group_shape[i]);
    let [x, y, z] = extent;
    let [gx, gy, gz] = layout.group_shape;
    // Mismatched geometry is rejected uniformly before any access or barrier.
    emit(
        &mut source,
        format_args!(
            "  if (any(grid != uint3({x}u, {y}u, {z}u)) || any(group_size != uint3({gx}u, {gy}u, {gz}u))) return;\n"
        ),
    );
    if !bound {
        source.push_str("  device const uint* cb = input;\n");
    }
    source.push_str("  uint lane_index = tid.x + grid.x * (tid.y + grid.y * tid.z);\n  uint local_index = lid.x + group_size.x * (lid.y + group_size.y * lid.z);\n  uint written_mask = 0u;\n");
    registers(&mut source, layout);
    if layout.tgsm != 0 {
        emit(
            &mut source,
            format_args!(
                "  threadgroup atomic_uint tgsm[{}];\n  for (uint i = local_index; i < {}u; i += {}u) atomic_store_explicit(&tgsm[i], 0u, memory_order_relaxed);\n  threadgroup_barrier(mem_flags::mem_threadgroup);\n",
                layout.tgsm, layout.tgsm, layout.group
            ),
        );
    }
    lower(
        shader,
        layout,
        &mut source,
        structured_words,
        uav_words,
        sampling.is_some(),
        sampling.unwrap_or(&[SamplerLod::default(); COMPUTE_SLOTS]),
    )?;
    let required = layout.uav_mask().max(1);
    emit(
        &mut source,
        format_args!("  if (!valid || (written_mask & {required}u) != {required}u) {{\n"),
    );
    for slot in 0..COMPUTE_SLOTS {
        if required & (1 << slot) != 0 {
            let output = buffer_name(layout, "output", slot);
            emit(
                &mut source,
                format_args!(
                    "    {output}[lane_index * {}u] = 0xffffffffu;\n",
                    (layout.structured_uav[slot] / 4).max(layout.raw_uav_words_per_lane[slot])
                ),
            );
        }
    }
    source.push_str("  }\n}\n");
    if source.len() > 64 * 1024 {
        return Err(DxbcError::new(
            0,
            "generated MSL exceeds the native source limit",
        ));
    }
    Ok(source)
}

/// Translate the fixed one-triangle vertex/fragment stage contract.
/// Vertex buffer zero stores positions; buffer one stores the auxiliary
/// three-vector input and constant aperture. Fragment texture/sampler zero
/// are point/clamp RGBA8. The caller validates concrete inputs on the CPU.
pub fn graphics_msl(vertex: &Shader, pixel: &Shader) -> Result<String, DxbcError> {
    graphics_msl_profile(
        vertex,
        pixel,
        false,
        None,
        &[SamplerLod::default(); COMPUTE_SLOTS],
        false,
    )
}

/// Translate a bounded triangle-list pipeline with separate vertex positions
/// at buffer 0, attributes at buffer 1, and vertex CBV at buffer 2. The
/// fragment texture/sampler bindings remain texture(0) and sampler(0).
/// The caller supplies and validates attachments, state, and shader inputs.
pub fn graphics_msl_bound(vertex: &Shader, pixel: &Shader) -> Result<String, DxbcError> {
    graphics_msl_profile(
        vertex,
        pixel,
        true,
        None,
        &[SamplerLod::default(); COMPUTE_SLOTS],
        false,
    )
}

/// Generate a native instanced triangle-list pipeline. Vertex and auxiliary
/// streams are expanded in instance-major order by the guest input assembler;
/// the Metal vertex and instance IDs address the corresponding row.
pub fn graphics_msl_bound_instanced(
    vertex: &Shader,
    pixel: &Shader,
    vertices_per_instance: usize,
) -> Result<String, DxbcError> {
    if !(3..=1023).contains(&vertices_per_instance) || !vertices_per_instance.is_multiple_of(3) {
        return Err(DxbcError::new(0, "invalid instanced triangle-list extent"));
    }
    graphics_msl_profile(
        vertex,
        pixel,
        true,
        Some(vertices_per_instance),
        &[SamplerLod::default(); COMPUTE_SLOTS],
        false,
    )
}

/// Specialize the bound graphics shader to a draw's sampler LOD bias controls.
/// MSL bias operands avoid requiring the Apple10 sampler-bias capability.
pub fn graphics_msl_bound_with_sampler_lod(
    vertex: &Shader,
    pixel: &Shader,
    vertices_per_instance: Option<usize>,
    sampler_lod: &[SamplerLod; COMPUTE_SLOTS],
) -> Result<String, DxbcError> {
    if let Some(count) = vertices_per_instance
        && (!(3..=1023).contains(&count) || !count.is_multiple_of(3))
    {
        return Err(DxbcError::new(0, "invalid instanced triangle-list extent"));
    }
    for control in sampler_lod {
        control.validate()?;
    }
    graphics_msl_profile(
        vertex,
        pixel,
        true,
        vertices_per_instance,
        sampler_lod,
        false,
    )
}

/// Translate the bound profile using native Metal vertex attributes at 0..7.
/// Each attribute carries the exact assembled register words. The host must
/// provide compatible vertex and instance step functions for all streams.
pub fn graphics_msl_bound_with_sampler_lod_stage_in(
    vertex: &Shader,
    pixel: &Shader,
    vertices_per_instance: Option<usize>,
    sampler_lod: &[SamplerLod; COMPUTE_SLOTS],
) -> Result<String, DxbcError> {
    if let Some(count) = vertices_per_instance
        && (!(3..=1023).contains(&count) || !count.is_multiple_of(3))
    {
        return Err(DxbcError::new(0, "invalid instanced triangle-list extent"));
    }
    for control in sampler_lod {
        control.validate()?;
    }
    graphics_msl_profile(
        vertex,
        pixel,
        true,
        vertices_per_instance,
        sampler_lod,
        true,
    )
}

fn texture_parameters(source: &mut String, layout: &Layout) {
    for slot in 0..COMPUTE_SLOTS {
        let texture_name = if slot == 0 {
            "tex".into()
        } else {
            format!("tex_{slot}")
        };
        let sampler_name = if slot == 0 {
            "samp".into()
        } else {
            format!("samp_{slot}")
        };
        if layout.textures[slot] != 0 {
            let kind = if layout.depth_textures[slot] == Some(true) {
                "depth2d"
            } else {
                match layout.textures[slot] {
                    2 => "texture2d",
                    3 => "texture2d",
                    5 => "texture3d",
                    6 => "texturecube",
                    8 => "texture2d_array",
                    _ => unreachable!(),
                }
            };
            emit(
                source,
                format_args!(", {kind}<float> {texture_name} [[texture({slot})]]"),
            );
        }
        if layout.samplers[slot].is_some() {
            emit(
                source,
                format_args!(", sampler {sampler_name} [[sampler({slot})]]"),
            );
        }
    }
}

fn srv_buffer_parameters(source: &mut String, layout: &Layout) {
    for slot in 0..COMPUTE_SLOTS {
        if layout.raw_srv[slot] || layout.structured[slot] != 0 || layout.typed_srv[slot] != 0 {
            // Vertex attributes occupy 19..26 in the native stage-in path.
            let binding = if layout.stage == ShaderStage::Vertex {
                [3, 4, 5, 6, 27, 28, 29, 30][slot]
            } else {
                19 + slot
            };
            emit(
                source,
                format_args!(", device const uint* input_{slot} [[buffer({binding})]]"),
            );
        }
    }
}

/// Translate a bound pipeline with independent vertex and pixel sampler controls.
pub fn graphics_msl_bound_with_stage_sampler_lod(
    vertex: &Shader,
    pixel: &Shader,
    vertices_per_instance: Option<usize>,
    vertex_lod: &[SamplerLod; COMPUTE_SLOTS],
    pixel_lod: &[SamplerLod; COMPUTE_SLOTS],
    stage_in: bool,
) -> Result<String, DxbcError> {
    graphics_msl_bound_with_stage_resources(
        vertex,
        pixel,
        vertices_per_instance,
        vertex_lod,
        pixel_lod,
        stage_in,
        [0; COMPUTE_SLOTS],
        [0; COMPUTE_SLOTS],
    )
}

/// Translate a graphics pipeline with independent sampler controls and
/// validated read-only raw, structured and canonical typed buffer extents for each stage.
/// Pixel buffer SRVs t0..t7 bind at Metal buffer indices 19..26. Vertex
/// buffer SRVs use indices 3..6 and 27..30 to avoid native vertex streams.
#[allow(clippy::too_many_arguments)]
pub fn graphics_msl_bound_with_stage_resources(
    vertex: &Shader,
    pixel: &Shader,
    vertices_per_instance: Option<usize>,
    vertex_lod: &[SamplerLod; COMPUTE_SLOTS],
    pixel_lod: &[SamplerLod; COMPUTE_SLOTS],
    stage_in: bool,
    vertex_words: [usize; COMPUTE_SLOTS],
    pixel_words: [usize; COMPUTE_SLOTS],
) -> Result<String, DxbcError> {
    graphics_msl_bound_with_stage_uavs(
        vertex,
        pixel,
        vertices_per_instance,
        vertex_lod,
        pixel_lod,
        stage_in,
        vertex_words,
        pixel_words,
        [0; COMPUTE_SLOTS],
    )
}

/// Translate the bounded graphics profile with initial pixel UAV word extents.
/// Pixel UAV u0..u7 use Metal fragment buffer slots 0..7. The caller must
/// preflight the concrete draw to prove disjoint fragment ownership.
#[allow(clippy::too_many_arguments)]
pub fn graphics_msl_bound_with_stage_uavs(
    vertex: &Shader,
    pixel: &Shader,
    vertices_per_instance: Option<usize>,
    vertex_lod: &[SamplerLod; COMPUTE_SLOTS],
    pixel_lod: &[SamplerLod; COMPUTE_SLOTS],
    stage_in: bool,
    vertex_words: [usize; COMPUTE_SLOTS],
    pixel_words: [usize; COMPUTE_SLOTS],
    uav_words: [usize; COMPUTE_SLOTS],
) -> Result<String, DxbcError> {
    if let Some(count) = vertices_per_instance
        && (!(3..=1023).contains(&count) || !count.is_multiple_of(3))
    {
        return Err(DxbcError::new(0, "invalid instanced triangle-list extent"));
    }
    for control in vertex_lod.iter().chain(pixel_lod) {
        control.validate()?;
    }
    graphics_msl_profile_stages(
        vertex,
        pixel,
        true,
        vertices_per_instance,
        vertex_lod,
        pixel_lod,
        stage_in,
        vertex_words,
        pixel_words,
        uav_words,
    )
}

fn graphics_msl_profile(
    vertex: &Shader,
    pixel: &Shader,
    bound: bool,
    vertices_per_instance: Option<usize>,
    sampler_lod: &[SamplerLod; COMPUTE_SLOTS],
    stage_in: bool,
) -> Result<String, DxbcError> {
    graphics_msl_profile_stages(
        vertex,
        pixel,
        bound,
        vertices_per_instance,
        &[SamplerLod::default(); COMPUTE_SLOTS],
        sampler_lod,
        stage_in,
        [0; COMPUTE_SLOTS],
        [0; COMPUTE_SLOTS],
        [0; COMPUTE_SLOTS],
    )
}

#[allow(clippy::too_many_arguments)]
fn graphics_msl_profile_stages(
    vertex: &Shader,
    pixel: &Shader,
    bound: bool,
    vertices_per_instance: Option<usize>,
    vertex_lod: &[SamplerLod; COMPUTE_SLOTS],
    sampler_lod: &[SamplerLod; COMPUTE_SLOTS],
    stage_in: bool,
    vertex_words: [usize; COMPUTE_SLOTS],
    pixel_words: [usize; COMPUTE_SLOTS],
    uav_words: [usize; COMPUTE_SLOTS],
) -> Result<String, DxbcError> {
    if vertex.stage != ShaderStage::Vertex || pixel.stage != ShaderStage::Pixel {
        return Err(DxbcError::new(0, "expected vertex and pixel stages"));
    }
    let validate = if bound {
        interp::validate_graphics_bound
    } else {
        interp::validate
    };
    let vs = validate(vertex)?;
    let ps = validate(pixel)?;
    interp::validate_graphics_buffer_extents(&vs, vertex_words)?;
    interp::validate_graphics_buffer_extents(&ps, pixel_words)?;
    interp::validate_graphics_uav_extents(&ps, uav_words)?;
    if !bound && vs.has_vertex_systems() {
        return Err(DxbcError::new(
            0,
            "legacy graphics does not bind vertex system IDs",
        ));
    }
    if (!bound && !vs.vertex_has_varying()) || !vs.links_varyings(&ps) {
        return Err(DxbcError::new(0, "missing vertex varying output"));
    }
    let targets = ps
        .pixel_target_count()
        .ok_or_else(|| DxbcError::new(0, "invalid color outputs"))?;
    if !bound && (ps.depth_output || ps.front_face.is_some()) {
        return Err(DxbcError::new(
            0,
            "legacy graphics does not bind depth or front-face system values",
        ));
    }
    if !bound && ps.has_comparison_sampler() {
        return Err(DxbcError::new(
            0,
            "legacy graphics does not bind a comparison texture",
        ));
    }
    if !bound && ps.derivatives {
        return Err(DxbcError::new(
            0,
            "legacy graphics does not evaluate derivative quads",
        ));
    }
    if !bound && targets != 1 {
        return Err(DxbcError::new(
            0,
            "legacy graphics requires one render target",
        ));
    }
    if !bound && vs.cbv[0] > 3 {
        return Err(DxbcError::new(
            0,
            "legacy vertex constant aperture holds three vectors",
        ));
    }
    let mut source = HEADER.to_string();
    source.push_str("struct DxbcVertex { float4 position [[position]];");
    for (register, &mode) in ps.interpolation.iter().enumerate() {
        let interpolation = match mode {
            1 => "flat",
            2 => "center_perspective",
            4 => "center_no_perspective",
            _ => continue,
        };
        emit(
            &mut source,
            format_args!(" float4 varying_{register} [[{interpolation}]];"),
        );
    }
    source.push_str(" };\n");
    if stage_in {
        source.push_str("struct DxbcInput {");
        for register in 0..8 {
            emit(
                &mut source,
                format_args!(" uint4 register_{register} [[attribute({register})]];"),
            );
        }
        source.push_str(" };\n");
    }
    if vertices_per_instance.is_some() {
        source.push_str("vertex DxbcVertex dxbc_vertex(uint vertex_index [[vertex_id]], uint instance_index [[instance_id]]");
    } else {
        source.push_str("vertex DxbcVertex dxbc_vertex(uint id [[vertex_id]]");
    }
    if stage_in {
        source.push_str(", DxbcInput input [[stage_in]]");
    } else {
        source.push_str(", device const float4* positions [[buffer(0)]], device const float4* auxiliary [[buffer(1)]]");
    }
    if bound {
        source.push_str(", device const uint* cb [[buffer(2)]]");
        for (slot, &count) in vs.cbv.iter().enumerate().skip(1) {
            if count != 0 {
                emit(
                    &mut source,
                    format_args!(", device const uint* cb_{slot} [[buffer({})]]", 9 + slot),
                );
            }
        }
    }
    if !stage_in && vs.extended_vertex_inputs() {
        source.push_str(", device const float4* extra_registers [[buffer(17)]]");
    }
    if vs.has_vertex_systems() {
        source.push_str(", device const uint2* system_ids [[buffer(9)]]");
    }
    texture_parameters(&mut source, &vs);
    srv_buffer_parameters(&mut source, &vs);
    source.push_str(") {\n");
    if let Some(count) = vertices_per_instance {
        emit(
            &mut source,
            format_args!("  uint id = vertex_index + instance_index * {count}u;\n"),
        );
    }
    source.push_str("  uint4 v[8] = {};\n");
    if stage_in {
        for register in 0..8 {
            emit(
                &mut source,
                format_args!("  v[{register}] = input.register_{register};\n"),
            );
        }
    } else {
        source.push_str(
            "  v[0] = as_type<uint4>(positions[id]);\n  v[1] = as_type<uint4>(auxiliary[id]);\n",
        );
        if vs.extended_vertex_inputs() {
            source.push_str("  for (uint i = 0; i < 6; i++) v[i + 2] = as_type<uint4>(extra_registers[id * 6 + i]);\n");
        }
    }
    for (register, system) in vs.vertex_systems.iter().enumerate() {
        if let Some(system) = system {
            let channel = component(vs.vertex_system_component(register));
            let value = component(system.index());
            emit(
                &mut source,
                format_args!("  v[{register}].{channel} = system_ids[id].{value};\n"),
            );
        }
    }
    if !bound {
        source.push_str("  device const uint* cb = (device const uint*)auxiliary;\n");
    }
    registers(&mut source, &vs);
    lower(
        vertex,
        &vs,
        &mut source,
        vertex_words,
        [0; COMPUTE_SLOTS],
        bound,
        vertex_lod,
    )?;
    source
        .push_str("  if (!valid) return DxbcVertex{};\n  return DxbcVertex{as_type<float4>(o[0])");
    for (register, &mode) in ps.interpolation.iter().enumerate() {
        if mode != 0 {
            emit(
                &mut source,
                format_args!(", as_type<float4>(o[{}])", register + 1),
            );
        }
    }
    source.push_str("};\n}\n");
    let fragment_struct = ps.depth_output || targets > 1;
    if fragment_struct {
        source.push_str("struct DxbcFragment {");
        for target in 0..targets {
            emit(
                &mut source,
                format_args!(" float4 color_{target} [[color({target})]];"),
            );
        }
        if ps.depth_output {
            source.push_str(" float depth [[depth(any)]];");
        }
        source.push_str(" };\nfragment DxbcFragment dxbc_fragment(DxbcVertex in [[stage_in]]");
    } else if targets == 1 {
        source.push_str("fragment float4 dxbc_fragment(DxbcVertex in [[stage_in]]");
    } else {
        source.push_str("fragment void dxbc_fragment(DxbcVertex in [[stage_in]]");
    }
    if ps.front_face.is_some() {
        source.push_str(", bool front [[front_facing]]");
    }
    if ps.depth_output {
        source.push_str(", constant float2& dxbc_depth_range [[buffer(18)]]");
    }
    for (slot, &count) in ps.cbv.iter().enumerate() {
        if count != 0 {
            emit(
                &mut source,
                format_args!(", device const uint* cb_{slot} [[buffer({})]]", 10 + slot),
            );
        }
    }
    texture_parameters(&mut source, &ps);
    srv_buffer_parameters(&mut source, &ps);
    for slot in 0..COMPUTE_SLOTS {
        if ps.raw_uav[slot] || ps.structured_uav[slot] != 0 {
            emit(
                &mut source,
                format_args!(", device uint* output_{slot} [[buffer({slot})]]"),
            );
        }
    }
    source.push_str(") {\n  uint4 v[9] = {};\n");
    for (register, &mode) in ps.interpolation.iter().enumerate() {
        if mode != 0 {
            emit(
                &mut source,
                format_args!("  v[{register}] = as_type<uint4>(in.varying_{register});\n"),
            );
        }
    }
    if let Some(register) = ps.front_face {
        emit(
            &mut source,
            format_args!("  v[{register}] = uint4(front ? 0xffffffffu : 0u, 0u, 0u, 0u);\n"),
        );
    }
    if ps.depth_output {
        source.push_str("  uint depth_output = 0u;\n");
    }
    registers(&mut source, &ps);
    if ps.quad_replay {
        emit_quad_registers(&mut source, pixel, &ps);
    }
    lower(
        pixel,
        &ps,
        &mut source,
        pixel_words,
        uav_words,
        bound,
        sampler_lod,
    )?;
    source.push_str("  if (!valid) discard_fragment();\n");
    if fragment_struct {
        source.push_str("  return DxbcFragment{");
        for target in 0..targets {
            if target > 0 {
                source.push_str(", ");
            }
            emit(&mut source, format_args!("as_type<float4>(o[{target}])"));
        }
        if ps.depth_output {
            if targets > 0 {
                source.push_str(", ");
            }
            source.push_str(
                "clamp(as_type<float>(depth_output), dxbc_depth_range.x, dxbc_depth_range.y)",
            );
        }
        source.push_str("};\n}\n");
    } else if targets == 1 {
        source.push_str("  return as_type<float4>(o[0]);\n}\n");
    } else {
        source.push_str("}\n");
    }
    if source.len() > 64 * 1024 {
        return Err(DxbcError::new(
            0,
            "generated MSL exceeds the native source limit",
        ));
    }
    Ok(source)
}
