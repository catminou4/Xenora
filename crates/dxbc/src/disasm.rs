// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic token disassembly.
use crate::decode::{ComponentSelection, Operand, OperandModifier, Shader, ShaderStage};
use std::fmt::Write;

pub fn mnemonic(opcode: u16) -> &'static str {
    match opcode {
        0 => "add",
        1 => "and",
        2 => "break",
        3 => "breakc",
        4 => "call",
        5 => "callc",
        6 => "case",
        7 => "continue",
        8 => "continuec",
        9 => "cut",
        10 => "default",
        11 => "deriv_rtx",
        12 => "deriv_rty",
        13 => "discard",
        14 => "div",
        15 => "dp2",
        16 => "dp3",
        17 => "dp4",
        18 => "else",
        19 => "emit",
        20 => "emitthencut",
        21 => "endif",
        22 => "endloop",
        23 => "endswitch",
        24 => "eq",
        25 => "exp",
        26 => "frc",
        27 => "ftoi",
        28 => "ftou",
        29 => "ge",
        30 => "iadd",
        31 => "if",
        32 => "ieq",
        33 => "ige",
        34 => "ilt",
        35 => "imad",
        36 => "imax",
        37 => "imin",
        38 => "imul",
        39 => "ine",
        40 => "ineg",
        41 => "ishl",
        42 => "ishr",
        43 => "itof",
        44 => "label",
        45 => "ld",
        46 => "ld_ms",
        47 => "log",
        48 => "loop",
        49 => "lt",
        50 => "mad",
        51 => "min",
        52 => "max",
        53 => "customdata",
        54 => "mov",
        55 => "movc",
        56 => "mul",
        57 => "ne",
        58 => "nop",
        59 => "not",
        60 => "or",
        61 => "resinfo",
        62 => "ret",
        63 => "retc",
        64 => "round_ne",
        65 => "round_ni",
        66 => "round_pi",
        67 => "round_z",
        68 => "rsq",
        69 => "sample",
        70 => "sample_c",
        71 => "sample_c_lz",
        72 => "sample_l",
        73 => "sample_d",
        74 => "sample_b",
        75 => "sqrt",
        76 => "switch",
        77 => "sincos",
        78 => "udiv",
        79 => "ult",
        80 => "uge",
        81 => "umul",
        82 => "umad",
        83 => "umax",
        84 => "umin",
        85 => "ushr",
        86 => "utof",
        87 => "xor",
        88 => "dcl_resource",
        89 => "dcl_constant_buffer",
        90 => "dcl_sampler",
        91 => "dcl_index_range",
        92 => "dcl_gs_output_primitive_topology",
        93 => "dcl_gs_input_primitive",
        94 => "dcl_max_output_vertex_count",
        95 => "dcl_input",
        96 => "dcl_input_sgv",
        97 => "dcl_input_siv",
        98 => "dcl_input_ps",
        99 => "dcl_input_ps_sgv",
        100 => "dcl_input_ps_siv",
        101 => "dcl_output",
        102 => "dcl_output_sgv",
        103 => "dcl_output_siv",
        104 => "dcl_temps",
        105 => "dcl_indexable_temp",
        106 => "dcl_global_flags",
        108 => "lod",
        109 => "gather4",
        110 => "sample_pos",
        111 => "sample_info",
        113 => "hs_decls",
        114 => "hs_control_point_phase",
        115 => "hs_fork_phase",
        116 => "hs_join_phase",
        117 => "emit_stream",
        118 => "cut_stream",
        119 => "emitthencut_stream",
        120 => "interface_call",
        121 => "bufinfo",
        122 => "deriv_rtx_coarse",
        123 => "deriv_rtx_fine",
        124 => "deriv_rty_coarse",
        125 => "deriv_rty_fine",
        126 => "gather4_c",
        127 => "gather4_po",
        128 => "gather4_po_c",
        129 => "rcp",
        130 => "f32tof16",
        131 => "f16tof32",
        132 => "uaddc",
        133 => "usubb",
        134 => "countbits",
        135 => "firstbit_hi",
        136 => "firstbit_lo",
        137 => "firstbit_shi",
        138 => "ubfe",
        139 => "ibfe",
        140 => "bfi",
        141 => "bfrev",
        142 => "swapc",
        143 => "dcl_stream",
        144 => "dcl_function_body",
        145 => "dcl_function_table",
        146 => "dcl_interface",
        147 => "dcl_input_control_point_count",
        148 => "dcl_output_control_point_count",
        149 => "dcl_tess_domain",
        150 => "dcl_tess_partitioning",
        151 => "dcl_tess_output_primitive",
        152 => "dcl_hs_max_tessfactor",
        153 => "dcl_hs_fork_phase_instance_count",
        154 => "dcl_hs_join_phase_instance_count",
        155 => "dcl_thread_group",
        156 => "dcl_unordered_access_view_typed",
        157 => "dcl_unordered_access_view_raw",
        158 => "dcl_unordered_access_view_structured",
        159 => "dcl_thread_group_shared_memory_raw",
        160 => "dcl_thread_group_shared_memory_structured",
        161 => "dcl_resource_raw",
        162 => "dcl_resource_structured",
        163 => "ld_uav_typed",
        164 => "store_uav_typed",
        165 => "ld_raw",
        166 => "store_raw",
        167 => "ld_structured",
        168 => "store_structured",
        169 => "atomic_and",
        170 => "atomic_or",
        171 => "atomic_xor",
        172 => "atomic_cmp_store",
        173 => "atomic_iadd",
        174 => "atomic_imax",
        175 => "atomic_imin",
        176 => "atomic_umax",
        177 => "atomic_umin",
        178 => "imm_atomic_alloc",
        179 => "imm_atomic_consume",
        180 => "imm_atomic_iadd",
        181 => "imm_atomic_and",
        182 => "imm_atomic_or",
        183 => "imm_atomic_xor",
        184 => "imm_atomic_exch",
        185 => "imm_atomic_cmp_exch",
        186 => "imm_atomic_imax",
        187 => "imm_atomic_imin",
        188 => "imm_atomic_umax",
        189 => "imm_atomic_umin",
        190 => "sync",
        191 => "dadd",
        192 => "dmax",
        193 => "dmin",
        194 => "dmul",
        195 => "deq",
        196 => "dge",
        197 => "dlt",
        198 => "dne",
        199 => "dmov",
        200 => "dmovc",
        201 => "dtof",
        202 => "ftod",
        203 => "eval_snapped",
        204 => "eval_sample_index",
        205 => "eval_centroid",
        206 => "dcl_gs_instance_count",
        207 => "abort",
        208 => "debug_break",
        210 => "ddiv",
        211 => "dfma",
        212 => "drcp",
        213 => "msad",
        214 => "dtoi",
        215 => "dtou",
        216 => "itod",
        217 => "utod",
        219 => "gather4_feedback",
        220 => "gather4_c_feedback",
        221 => "gather4_po_feedback",
        222 => "gather4_po_c_feedback",
        223 => "ld_feedback",
        224 => "ld_ms_feedback",
        225 => "ld_uav_typed_feedback",
        226 => "ld_raw_feedback",
        227 => "ld_structured_feedback",
        228 => "sample_l_feedback",
        229 => "sample_c_lz_feedback",
        230 => "sample_clamp_feedback",
        231 => "sample_b_clamp_feedback",
        232 => "sample_d_clamp_feedback",
        233 => "sample_c_clamp_feedback",
        234 => "check_access_fully_mapped",
        _ => "unknown",
    }
}

fn operand_text(value: &Operand) -> String {
    let prefix = match value.kind {
        0 => "r",
        1 => "v",
        2 => "o",
        3 => "x",
        4 | 5 => "l",
        6 => "s",
        7 => "t",
        8 => "cb",
        9 => "icb",
        10 => "l",
        11 => "vPrim",
        12 => "oDepth",
        13 => "null",
        14 => "rasterizer",
        15 => "oMask",
        16 => "m",
        17 => "fb",
        18 => "ft",
        19 => "fp",
        20 => "fi",
        21 => "fo",
        22 => "vOutputControlPointID",
        23 => "vForkInstanceID",
        24 => "vJoinInstanceID",
        25 => "vicp",
        26 => "vocp",
        27 => "vpc",
        28 => "vDomain",
        29 => "this",
        30 => "u",
        31 => "g",
        32 => "vThreadID",
        33 => "vThreadGroupID",
        34 => "vThreadIDInGroup",
        35 => "vCoverage",
        36 => "vThreadIDInGroupFlattened",
        37 => "vGSInstanceID",
        38 => "oDepthGE",
        39 => "oDepthLE",
        40 => "vCycleCounter",
        41 => "oStencilRef",
        42 => "vInnerCoverage",
        _ => "?",
    };
    let mut text = prefix.to_owned();
    if !value.immediate.is_empty() {
        text.push('(');
        for (i, word) in value.immediate.iter().enumerate() {
            if i != 0 {
                text.push_str(", ");
            }
            let _ = write!(text, "0x{word:08x}");
        }
        text.push(')');
    } else {
        for (i, index) in value.indices.iter().enumerate() {
            let bracketed = i > 0 || index.relative.is_some();
            if bracketed {
                text.push('[');
            }
            if let Some(immediate) = index.immediate {
                let _ = write!(text, "{immediate}");
            }
            if let Some(relative) = &index.relative {
                if index.immediate.is_some() {
                    text.push_str(" + ");
                }
                text.push_str(&operand_text(relative));
            }
            if bracketed {
                text.push(']');
            }
        }
        let channels = ['x', 'y', 'z', 'w'];
        match value.components {
            ComponentSelection::Mask(mask) if mask != 0 && mask != 15 => {
                text.push('.');
                for (i, c) in channels.iter().enumerate() {
                    if mask & (1 << i) != 0 {
                        text.push(*c);
                    }
                }
            }
            ComponentSelection::Swizzle(sw) if sw != [0, 1, 2, 3] => {
                text.push('.');
                for c in sw {
                    text.push(channels.get(c as usize).copied().unwrap_or('?'));
                }
            }
            ComponentSelection::Select(c) => {
                text.push('.');
                text.push(channels.get(c as usize).copied().unwrap_or('?'));
            }
            _ => {}
        }
    }
    match value.modifier {
        OperandModifier::None => text,
        OperandModifier::Neg => format!("-{text}"),
        OperandModifier::Abs => format!("|{text}|"),
        OperandModifier::AbsNeg => format!("-|{text}|"),
    }
}

pub fn disassemble(shader: &Shader) -> String {
    let stage = match shader.stage {
        ShaderStage::Pixel => "ps",
        ShaderStage::Vertex => "vs",
        ShaderStage::Geometry => "gs",
        ShaderStage::Hull => "hs",
        ShaderStage::Domain => "ds",
        ShaderStage::Compute => "cs",
    };
    let mut text = format!("{stage}_{}_{}\n", shader.major, shader.minor);
    let mut depth: usize = 0;
    for inst in &shader.instructions {
        if matches!(inst.opcode, 18 | 21 | 22 | 23) {
            depth = depth.saturating_sub(1);
        }
        for _ in 0..depth.min(64) {
            text.push_str("  ");
        }
        let name = match inst.opcode {
            89 => "dcl_constantbuffer",
            106 => "dcl_globalFlags",
            156 => "dcl_uav_typed",
            157 => "dcl_uav_raw",
            158 => "dcl_uav_structured",
            159 => "dcl_tgsm_raw",
            160 => "dcl_tgsm_structured",
            _ => mnemonic(inst.opcode),
        };
        text.push_str(name);
        match inst.opcode {
            3 | 5 | 8 | 13 | 31 | 63 => text.push_str(if inst.controls & (1 << 18) == 0 {
                "_z"
            } else {
                "_nz"
            }),
            190 => {
                for (bit, suffix) in [(14, "_uglobal"), (13, "_ugroup"), (12, "_g"), (11, "_t")] {
                    if inst.controls & (1 << bit) != 0 {
                        text.push_str(suffix);
                    }
                }
            }
            0..=87 if inst.controls & (1 << 13) != 0 => text.push_str("_sat"),
            _ => {}
        }
        let mut sep = " ";
        let mut literals = inst.data.as_slice();
        if matches!(inst.opcode, 88 | 156) {
            const DIMENSIONS: [&str; 13] = [
                "unknown",
                "buffer",
                "texture1d",
                "texture2d",
                "texture2dms",
                "texture3d",
                "texturecube",
                "texture1darray",
                "texture2darray",
                "texture2dmsarray",
                "texturecubearray",
                "raw_buffer",
                "structured_buffer",
            ];
            const RETURN_TYPES: [&str; 10] = [
                "unknown",
                "unorm",
                "snorm",
                "sint",
                "uint",
                "float",
                "mixed",
                "double",
                "continued",
                "unused",
            ];
            let dimension = ((inst.controls >> 11) & 31) as usize;
            text.push('_');
            text.push_str(DIMENSIONS.get(dimension).copied().unwrap_or("unknown"));
            if let Some((&returns, rest)) = literals.split_first() {
                text.push_str(" (");
                for i in 0..4 {
                    if i != 0 {
                        text.push(',');
                    }
                    let ty = ((returns >> (i * 4)) & 15) as usize;
                    text.push_str(RETURN_TYPES.get(ty).copied().unwrap_or("unknown"));
                }
                text.push(')');
                literals = rest;
            }
        }
        if matches!(inst.opcode, 98 | 100) {
            const MODES: [&str; 8] = [
                "undefined",
                "constant",
                "linear",
                "linear centroid",
                "linear noperspective",
                "linear noperspective centroid",
                "linear sample",
                "linear noperspective sample",
            ];
            text.push(' ');
            text.push_str(
                MODES
                    .get(((inst.controls >> 11) & 15) as usize)
                    .copied()
                    .unwrap_or("unknown"),
            );
        }
        if inst.opcode == 106 {
            for (i, flag) in [
                "refactoringAllowed",
                "enableDoublePrecisionFloatOps",
                "forceEarlyDepthStencil",
                "enableRawAndStructuredBuffers",
                "skipOptimization",
                "enableMinimumPrecision",
                "enableDoubleExtensions",
                "enableShaderExtensions",
                "allResourcesBound",
            ]
            .iter()
            .enumerate()
            {
                if inst.controls & (1 << (11 + i)) != 0 {
                    text.push_str(sep);
                    text.push_str(flag);
                    sep = " | ";
                }
            }
        }
        for operand in &inst.operands {
            text.push_str(sep);
            text.push_str(&operand_text(operand));
            sep = ", ";
        }
        if inst.opcode == 89 {
            text.push_str(sep);
            text.push_str(if inst.controls & (1 << 11) == 0 {
                "immediateIndexed"
            } else {
                "dynamicIndexed"
            });
            sep = ", ";
        }
        if inst.opcode == 90 {
            text.push_str(sep);
            text.push_str(match (inst.controls >> 11) & 15 {
                0 => "mode_default",
                1 => "mode_comparison",
                2 => "mode_mono",
                _ => "mode_unknown",
            });
            sep = ", ";
        }
        for (i, word) in literals.iter().enumerate() {
            text.push_str(sep);
            let system_value = if i == 0 && matches!(inst.opcode, 96 | 97 | 99 | 100 | 102 | 103) {
                [
                    "undefined",
                    "position",
                    "clip_distance",
                    "cull_distance",
                    "render_target_array_index",
                    "viewport_array_index",
                    "vertex_id",
                    "primitive_id",
                    "instance_id",
                    "is_front_face",
                    "sample_index",
                ]
                .get(*word as usize)
                .copied()
            } else {
                None
            };
            if let Some(name) = system_value {
                text.push_str(name);
            } else {
                let _ = write!(text, "{word}");
            }
            sep = ", ";
        }
        if !inst.extensions.is_empty() {
            text.push_str(" // extension words:");
            for word in &inst.extensions {
                let _ = write!(text, " 0x{word:08x}");
            }
        }
        text.push('\n');
        if matches!(inst.opcode, 18 | 31 | 48 | 76) {
            depth += 1;
        }
    }
    text
}
