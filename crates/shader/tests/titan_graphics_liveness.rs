// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_shader::{Architecture::Gfx1030, CompileError, compile_graphics};

const VS: &[u8] =
    include_bytes!("../../../fixtures/rdna2/titan-graphics-liveness-fixtures/live-vs.bin");
const PS: &[u8] =
    include_bytes!("../../../fixtures/rdna2/titan-graphics-liveness-fixtures/live-ps.bin");
const SAMPLE_PS: &[u8] =
    include_bytes!("../../../fixtures/rdna2/titan-graphics-liveness-fixtures/dead-sample-ps.bin");
const CONSTANT_VS: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-constant-vs.bin");
const DEPTH_PS: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-depth-ps.bin");

fn assert_assignments(ir: &str, msl: &str, retained: &[usize], eliminated: &[usize]) {
    for &value in retained {
        assert!(ir.contains(&format!("t{value} = ")), "IR t{value}");
        assert!(
            msl.contains(&format!("float t{value} = ")),
            "live MSL t{value}"
        );
    }
    for &value in eliminated {
        assert!(
            ir.contains(&format!("t{value} = ")),
            "missing diagnostic IR t{value}"
        );
        assert!(
            !msl.contains(&format!("float t{value} = ")),
            "dead MSL t{value}"
        );
    }
}

#[test]
fn removes_transitively_dead_writes_but_preserves_full_verified_ir() {
    let shader = compile_graphics(Gfx1030, VS, PS).unwrap();
    let (vertex_ir, pixel_ir) = shader.ir.split_once("pixel:\n").unwrap();
    let (vertex_msl, pixel_msl) = shader.msl.split_once("fragment PixelOutput").unwrap();
    assert_assignments(
        vertex_ir,
        vertex_msl,
        &[0, 1, 2, 3, 4, 5, 6, 7, 11, 12],
        &[8, 9, 10, 13],
    );
    assert_assignments(
        pixel_ir,
        pixel_msl,
        &[0, 1, 2, 3, 4, 8, 10, 11],
        &[5, 6, 7, 9],
    );
    assert!(vertex_msl.contains("output.parameter0 = float4(t12, t5, t6, t7)"));
    assert!(pixel_msl.contains("output.color0 = float4(t8, t1, t2, t3)"));
    assert!(pixel_msl.contains("output.color1 = float4(t10, t11, t11, t10)"));
    assert!(shader.disassembly.contains("v_add3_u32"));
}

#[test]
fn retains_sample_resource_interface_and_coordinate_dependencies() {
    let shader = compile_graphics(Gfx1030, VS, SAMPLE_PS).unwrap();
    let (_, pixel_ir) = shader.ir.split_once("pixel:\n").unwrap();
    let (_, pixel_msl) = shader.msl.split_once("fragment PixelOutput").unwrap();
    assert_assignments(pixel_ir, pixel_msl, &[0, 1, 2, 3, 4, 5], &[7, 8, 9, 10]);
    assert!(
        pixel_msl
            .contains("t6 = tex0.sample(samp0, float2(t5, t1), level(t4 + xenora_lod_bias[0]))")
    );
    assert!(pixel_msl.contains("texture2d<float, access::sample> tex0 [[texture(0)]]"));
    assert!(pixel_msl.contains("sampler samp0 [[sampler(0)]]"));
}

#[test]
fn retains_position_input_and_depth_export_roots() {
    let shader = compile_graphics(Gfx1030, CONSTANT_VS, DEPTH_PS).unwrap();
    let (vertex_msl, pixel_msl) = shader.msl.split_once("fragment PixelOutput").unwrap();
    for index in 0..8 {
        assert!(
            vertex_msl.contains(&format!("float t{index} = ")),
            "input t{index}"
        );
    }
    assert!(pixel_msl.contains("float t2 = as_type<float>(0x3f800000u)"));
    assert!(pixel_msl.contains("output.depth = t2"));
}

#[test]
fn dead_instruction_with_uninitialized_source_still_fails_verification() {
    let mut vertex = VS.to_vec();
    assert_eq!(&vertex[4..8], &[0x08, 0x09, 0x12, 0x3a]);
    vertex[4] = 254; // VOP2 SRC0 becomes uninitialized v254.
    let error = compile_graphics(Gfx1030, &vertex, PS).unwrap_err();
    assert!(
        matches!(error, CompileError::GraphicsStage { stage: "vertex", error: ref inner }
        if matches!(inner.as_ref(), CompileError::Verify {offset: 4, reason: "source VGPR is uninitialized or reserved"})),
        "{error}"
    );
}

#[test]
fn dead_ternary_modifier_still_fails_decoding() {
    let mut pixel = PS.to_vec();
    const OFFSET: usize = 0x2c;
    assert_eq!(
        &pixel[OFFSET..OFFSET + 8],
        &[0x0a, 0x00, 0x6d, 0xd7, 0x09, 0x07, 0x12, 0x04]
    );
    pixel[OFFSET + 1] |= 0x80; // CLAMP is outside the supported integer form.
    let error = compile_graphics(Gfx1030, VS, &pixel).unwrap_err();
    assert!(
        matches!(error, CompileError::GraphicsStage { stage: "pixel", error: ref inner }
        if matches!(inner.as_ref(), CompileError::Decode(decode) if decode.offset == OFFSET)),
        "{error}"
    );
}

#[test]
fn unused_interpolation_still_requires_matching_vertex_parameter() {
    // Original LLVM gfx1030 adjacent attr1.x phase pair. Its result is never used.
    let mut pixel = vec![0x00, 0x04, 0x38, 0xc8, 0x01, 0x04, 0x39, 0xc8];
    pixel.extend_from_slice(PS);
    let error = compile_graphics(Gfx1030, VS, &pixel).unwrap_err();
    assert!(
        matches!(error, CompileError::GraphicsLink { reason } if reason.contains("same slots")),
        "{error}"
    );
}
