// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_shader::{Architecture, PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT, compile_graphics};

use super::context;

const ENTRIES: [&str; 2] = [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT];
const POSITIONS: [[f32; 4]; 3] = [
    [-1.0, -1.0, 0.5, 1.0],
    [3.0, -1.0, 0.5, 1.0],
    [-1.0, 3.0, 0.5, 1.0],
];
const CLEAR: [u8; 4] = [19, 43, 93, 251];

#[test]
fn translated_constant_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-constant-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-constant-ps.bin"),
    )
    .expect("compile constant graphics fixture");
    let gpu = context();
    // This triangle falls entirely past the right clipping plane.
    let offscreen = POSITIONS.map(|[_, y, z, w]| [2.0, y, z, w]);
    for (positions, pixel) in [(&POSITIONS, [255, 0, 0, 255]), (&offscreen, CLEAR)] {
        let actual = gpu
            .render_rgba8(
                &compiled.msl,
                ENTRIES,
                positions,
                &[[0.0; 4]; 3],
                [4, 3],
                CLEAR,
            )
            .expect("draw translated constant pixel shader");
        assert_eq!(actual, pixel.repeat(12));
    }
}

#[test]
fn translated_half_precision_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-half-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-half-ps.bin"),
    )
    .expect("compile half-precision graphics fixture");
    // Every vertex exports the same PARAM0, so the interpolated attribute is
    // constant and the expected color is independent of the barycentrics.
    // Vertex: f16(f16(0.3) * 0.5) = 0.1500244140625; pixel: f16(that * 2.0) =
    // 0.300048828125, which the RGBA8 target rounds to 77. Alpha stays 1.0.
    let colors = [[0.3, 0.3, 0.3, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated half-precision shader");
    assert_eq!(actual, [77, 77, 77, 255].repeat(16));
}

#[test]
fn translated_vop3_floor_rpi_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-flr-rpi-ps.bin"),
    )
    .expect("compile VOP3 floor/RPI graphics fixture");
    let gpu = context();
    for (input, pixel) in [(0.25, [0, 0, 0, 255]), (0.75, [255, 0, 255, 255])] {
        let colors = [[input, input, input, 1.0]; 3];
        let actual = gpu
            .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
            .expect("draw translated VOP3 floor/RPI shader");
        assert_eq!(actual, pixel.repeat(16));
    }
}

#[test]
fn translated_vop3_rounding_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-round-ps.bin"),
    )
    .expect("compile VOP3 rounding graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 rounding shader");
    assert_eq!(actual, [255, 0, 255, 255].repeat(16));
}

#[test]
fn translated_vop3_conversion_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-cvt-ps.bin"),
    )
    .expect("compile VOP3 conversion graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 conversion shader");
    assert_eq!(actual, [64, 64, 64, 255].repeat(16));
}

#[test]
fn translated_vop3_unary_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-unary-ps.bin"),
    )
    .expect("compile VOP3 unary graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 unary shader");
    assert_eq!(actual, [255, 0, 255, 255].repeat(16));
}

#[test]
fn translated_vop3_max_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-max-ps.bin"),
    )
    .expect("compile VOP3 f16 max graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 f16 max shader");
    assert_eq!(actual, [128, 255, 128, 255].repeat(16));
}

#[test]
fn translated_vop3_pack_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-pack-ps.bin"),
    )
    .expect("compile VOP3 f16 pack graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 f16 pack shader");
    assert_eq!(actual, [64, 128, 64, 255].repeat(16));
}

#[test]
fn translated_vop3_med3_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-med3-ps.bin"),
    )
    .expect("compile VOP3 f16 med3 graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 f16 med3 shader");
    assert_eq!(actual, [128, 128, 128, 255].repeat(16));
}

#[test]
fn translated_vop3_min3_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-min3-ps.bin"),
    )
    .expect("compile VOP3 f16 min3 graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 f16 min3 shader");
    assert_eq!(actual, [64, 64, 64, 255].repeat(16));
}

#[test]
fn translated_vop3_ldexp_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-ldexp-ps.bin"),
    )
    .expect("compile VOP3 f16 LDEXP graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 f16 LDEXP shader");
    assert_eq!(actual, [128, 128, 128, 255].repeat(16));
}

#[test]
fn translated_vop3_fma_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-fma-ps.bin"),
    )
    .expect("compile VOP3 f16 FMA graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 f16 FMA shader");
    assert_eq!(actual, [159, 159, 159, 255].repeat(16));
}

#[test]
fn translated_vop3_f16_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-vop3-f16-ps.bin"),
    )
    .expect("compile VOP3 f16 graphics fixture");
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated VOP3 f16 shader");
    assert_eq!(actual, [159, 159, 159, 255].repeat(16));
}

#[test]
fn translated_packed_selection_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-packed-sel-ps.bin"),
    )
    .expect("compile packed selection graphics fixture");
    // With OP_SEL selecting the high halves of both constants, the low result
    // half is binary16 1.0 * 0.5 = 0.5 and the widened export gives 128.
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated packed selection shader");
    assert_eq!(actual, [128, 128, 128, 255].repeat(16));
}

#[test]
fn translated_f16_alu_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-f16-alu-ps.bin"),
    )
    .expect("compile f16 ALU graphics fixture");
    // The pixel stage rounds 0.25 to binary16, computes 0.25 * 0.5 + 0.5 =
    // 0.625 with the fused accumulate form and widens the result.
    let colors = [[0.25, 0.25, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated f16 ALU shader");
    assert_eq!(actual, [159, 159, 159, 255].repeat(16));
}

#[test]
fn translated_frexp_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-frexp-ps.bin"),
    )
    .expect("compile frexp graphics fixture");
    // The pixel stage exports frexp_mant(0.3) = 0.6 for red, the free exponent
    // of 0.5 (zero) for green, fract(0.25) = 0.25 for blue and alpha 1.0.
    let colors = [[0.3, 0.5, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated frexp shader");
    assert_eq!(actual, [153, 0, 64, 255].repeat(16));
}

#[test]
fn translated_packed_integer_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-constant-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-packed-ps.bin"),
    )
    .expect("compile packed graphics fixture");
    // The packed integer add turns the binary16 0.5 pair into 0x3c00 (1.0) in
    // both halves, and the dot product of the packed ones accumulates 2.0,
    // which clamps to white on export.
    let gpu = context();
    let actual = gpu
        .render_rgba8(
            &compiled.msl,
            ENTRIES,
            &POSITIONS,
            &[[0.0; 4]; 3],
            [4, 4],
            CLEAR,
        )
        .expect("draw translated packed shader");
    assert_eq!(actual, [255, 255, 255, 255].repeat(16));
}

#[test]
fn translated_mrt0_to_mrt2_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-constant-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-mrt-ps.bin"),
    )
    .expect("compile MRT graphics fixture");
    let targets = context()
        .render_rgba8_mrt(
            &compiled.msl,
            ENTRIES,
            &POSITIONS,
            &[[0.0; 4]; 3],
            [4, 4],
            CLEAR,
            3,
        )
        .expect("draw translated MRT pixel shader");
    assert_eq!(targets.len(), 3);
    assert_eq!(targets[0], [255, 0, 0, 255].repeat(16));
    assert_eq!(targets[1], [0, 255, 0, 255].repeat(16));
    assert_eq!(targets[2], [0, 0, 255, 255].repeat(16));

    for count in [0, 5] {
        let error = context()
            .render_rgba8_mrt(
                &compiled.msl,
                ENTRIES,
                &POSITIONS,
                &[[0.0; 4]; 3],
                [4, 4],
                CLEAR,
                count,
            )
            .expect_err("target count outside the bounded contract");
        assert!(error.to_string().contains("1..=4"), "{error}");
    }
}

#[test]
fn translated_depth_export_pixel_shader() {
    use xenora_metal::{
        ConstantBufferBinding, DepthCompare, DepthState, GraphicsColorFormat, GraphicsColorTarget,
        GraphicsPass, GraphicsPassDraw,
    };

    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-constant-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-depth-ps.bin"),
    )
    .expect("compile depth graphics fixture");
    let mut colors = Vec::new();
    for value in [0.0f32; 12] {
        colors.extend_from_slice(&value.to_le_bytes());
    }
    let output = context()
        .render_graphics_pass(&GraphicsPass {
            source: &compiled.msl,
            entries: ENTRIES,
            width: 4,
            height: 4,
            color_targets: &[GraphicsColorTarget {
                format: GraphicsColorFormat::Rgba8Unorm,
                clear: [0.0, 0.0, 0.0, 1.0],
            }],
            clear_depth: Some(0.0),
            draws: &[GraphicsPassDraw {
                positions: POSITIONS,
                depth: DepthState {
                    compare: DepthCompare::Always,
                    write: true,
                },
            }],
            vertex_constants: &[ConstantBufferBinding {
                slot: 1,
                bytes: &colors,
            }],
            fragment_constants: &[],
        })
        .expect("draw translated depth export shader");
    assert_eq!(output.colors[0], [255, 0, 0, 255].repeat(16));
    assert_eq!(output.depth.expect("depth readback"), [1.0f32; 16]);
}

#[test]
fn translated_multivarying_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-multivarying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-multivarying-ps.bin"),
    )
    .expect("compile multivarying graphics fixture");
    let mut positions = POSITIONS;
    positions[1] = positions[1].map(|component| 2.0 * component);
    let colors = [
        [0.0, 0.0, 0.0, 1.0],
        [128.0 / 255.0, 0.0, 64.0 / 255.0, 1.0],
        [0.0, 128.0 / 255.0, 64.0 / 255.0, 1.0],
    ];
    let actual = context()
        .render_rgba8(&compiled.msl, ENTRIES, &positions, &colors, [4, 4], CLEAR)
        .expect("draw translated multivarying pixel shader");

    // Red/green are PARAM0 and match the single-varying proof. Blue and
    // alpha come from PARAM1, whose vertex shader halves the source color;
    // uniform alpha therefore becomes exactly one half.
    let expected: Vec<u8> = (0..4)
        .flat_map(|y| {
            (0..4).flat_map(move |x| {
                let u = 2 * x + 1;
                let v = 2 * (7 - 2 * y);
                let sum = 32 - u;
                let byte = |value| ((value + sum / 2) / sum) as u8;
                [byte(128 * u), byte(128 * v), byte(32 * (u + v)), 128]
            })
        })
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn translated_integer_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-int-ps.bin"),
    )
    .expect("compile integer graphics fixture");
    // The pixel stage flips the red attribute's sign bit with XOR, so the
    // exported -0.5 clamps to zero; the green channel converts the integer
    // constant 1 to 1.0; blue keeps 0.25 and alpha keeps 1.0.
    let colors = [[0.5, 0.5, 0.25, 1.0]; 3];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &POSITIONS, &colors, [4, 4], CLEAR)
        .expect("draw translated integer shader");
    assert_eq!(actual, [0, 255, 64, 255].repeat(16));
}

#[test]
fn translated_varying_pixel_shader() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-varying-ps.bin"),
    )
    .expect("compile varying graphics fixture");
    // Double the second vertex's homogeneous coordinates to keep the
    // projected triangle fixed but vary its perspective interpolation weight.
    let mut positions = POSITIONS;
    positions[1] = positions[1].map(|component| 2.0 * component);
    let colors = [
        [0.0, 0.0, 0.0, 1.0],
        [128.0 / 255.0, 0.0, 64.0 / 255.0, 1.0],
        [0.0, 128.0 / 255.0, 64.0 / 255.0, 1.0],
    ];
    let gpu = context();
    let actual = gpu
        .render_rgba8(&compiled.msl, ENTRIES, &positions, &colors, [4, 4], CLEAR)
        .expect("draw translated varying pixel shader");

    // The triangle legs span eight pixels from the bottom-left viewport
    // corner. At pixel centers the second and third vertex's affine
    // weights are (2x+1)/16 and (7-2y)/16. Dividing each by its clip W
    // and normalizing gives the perspective weights below. The odd
    // denominator makes nearest-byte conversion unambiguous.
    let expected: Vec<u8> = (0..4)
        .flat_map(|y| {
            (0..4).flat_map(move |x| {
                let u = 2 * x + 1;
                let v = 2 * (7 - 2 * y);
                let sum = 32 - u;
                let byte = |value| ((value + sum / 2) / sum) as u8;
                [byte(128 * u), byte(128 * v), byte(64 * (u + v)), 255]
            })
        })
        .collect();
    assert_eq!(actual, expected);

    let swapped_colors = colors.map(|[r, g, b, a]| [g, r, b, a]);
    let swapped = gpu
        .render_rgba8(
            &compiled.msl,
            ENTRIES,
            &positions,
            &swapped_colors,
            [4, 4],
            CLEAR,
        )
        .expect("draw the same translated shader with red and green vertex data swapped");
    let mut expected_swapped = expected.clone();
    for pixel in expected_swapped.as_chunks_mut::<4>().0 {
        pixel.swap(0, 1);
    }
    assert_ne!(expected_swapped, expected);
    assert_eq!(swapped, expected_swapped);
    println!("checked 16 perspective-interpolated RGBA8 pixels per color input");
}

#[test]
fn translated_render_rejects_out_of_policy_inputs() {
    let gpu = context();
    for extent in [[0, 1], [64, 65], [usize::MAX, 2]] {
        let error = gpu
            .render_rgba8("unused", ENTRIES, &POSITIONS, &[[0.0; 4]; 3], extent, CLEAR)
            .expect_err("invalid dimensions must fail before MSL compilation");
        assert_eq!(error.operation, "render bounds");
    }
    let error = gpu
        .render_rgba8(
            "unused",
            ENTRIES,
            &POSITIONS,
            &[[f32::NAN; 4]; 3],
            [1, 1],
            CLEAR,
        )
        .expect_err("non-finite colors must fail before MSL compilation");
    assert_eq!(error.operation, "render input");
}

#[test]
fn transformed_vertex_shader_draws_three_interior_pixels() {
    let constant_ps = include_bytes!("../../../../fixtures/rdna2/x9-constant-ps.bin");
    let transformed = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-transform-vs.bin"),
        constant_ps,
    )
    .expect("compile position transform");
    let passthrough = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-constant-vs.bin"),
        constant_ps,
    )
    .expect("compile pass-through control");
    let positions = [
        [-1.5, -1.0, 0.5, 1.0],
        [0.5, -1.0, 0.5, 1.0],
        [-1.5, 2.0, 0.5, 1.0],
    ];

    // Scaling x and y by half and biasing x by one quarter places the
    // vertices at (1, 3), (3, 3), and (1, 0) in this 4x4 viewport.
    // A sample center is inside exactly when 1 < x < 3 and
    // 3*(x-1)/2 < y < 3. No edge crosses a sample center.
    let mut expected = [CLEAR; 16];
    for index in [5, 9, 10] {
        expected[index] = [255, 0, 0, 255];
    }
    let gpu = context();
    let colors = [[0.0; 4]; 3];
    let transformed_pixels = gpu
        .render_rgba8(
            &transformed.msl,
            ENTRIES,
            &positions,
            &colors,
            [4, 4],
            CLEAR,
        )
        .expect("draw translated transform");
    assert_eq!(transformed_pixels, expected.as_flattened());

    let passthrough_pixels = gpu
        .render_rgba8(
            &passthrough.msl,
            ENTRIES,
            &positions,
            &colors,
            [4, 4],
            CLEAR,
        )
        .expect("draw unchanged positions through pass-through control");
    // Without the transform, the diagonal extends from (-1, -2) to (3, 4)
    // and the viewport clips both the left and upper edges of the triangle.
    let mut expected_passthrough = [CLEAR; 16];
    for index in [0, 4, 8, 9, 12, 13, 14] {
        expected_passthrough[index] = [255, 0, 0, 255];
    }
    assert_eq!(passthrough_pixels, expected_passthrough.as_flattened());
    println!("checked 3 covered pixels and 13 clear pixels from translated vertex arithmetic");
}

#[test]
fn translated_image_sample_lz_pixel_shader_matches_cpu_reference() {
    let gpu = context();

    // 1. Prepare 2x2 RGBA8 texture with four distinct colors:
    // (0, 0): Red   [255,   0,   0, 255]
    // (1, 0): Green [  0, 255,   0, 255]
    // (0, 1): Blue  [  0,   0, 255, 255]
    // (1, 1): White [255, 255, 255, 255]
    let texels_level0: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    let tex_desc = xenora_metal::texture_pipeline::Rgba8TextureDesc::new(2, 2, 1)
        .expect("valid 2x2 texture desc");
    let mip0 = xenora_metal::texture_pipeline::Rgba8MipLevel::new_packed(0, 2, 2, &texels_level0);
    let texture =
        xenora_metal::texture_pipeline::MetalRgba8Texture::upload(gpu.device(), tex_desc, &[mip0])
            .expect("upload RGBA8 2x2 texture to Metal");

    // 2. Create native Metal sampler (nearest, clamp-to-edge)
    let sampler_desc = xenora_texture::SamplerDesc::nearest_clamp();
    let sampler = xenora_metal::sampler::MetalSampler::new(gpu.device(), sampler_desc)
        .expect("create native Metal sampler");

    // 3. VS: x9-varying-vs.bin exports position from buffer(0) and UV from buffer(1) via param0
    let vs_bytes = include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin");

    // 4. PS: genuine gfx1030 machine-code instructions:
    // v_interp_p1_f32_e32 v2, v0, attr0.x
    // v_interp_p2_f32_e32 v2, v1, attr0.x
    // v_interp_p1_f32_e32 v3, v0, attr0.y
    // v_interp_p2_f32_e32 v3, v1, attr0.y
    // image_sample_lz v[4:7], v[2:3], s[0:7], s[8:11] dmask:0xf dim:SQ_RSRC_IMG_2D
    // exp mrt0, v4, v5, v6, v7 done vm
    // s_endpgm
    let mut ps_bytes = Vec::new();
    ps_bytes.extend_from_slice(&[0x00, 0x00, 0x08, 0xc8]); // v_interp_p1_f32_e32 v2, v0, attr0.x
    ps_bytes.extend_from_slice(&[0x01, 0x00, 0x09, 0xc8]); // v_interp_p2_f32_e32 v2, v1, attr0.x
    ps_bytes.extend_from_slice(&[0x00, 0x01, 0x0c, 0xc8]); // v_interp_p1_f32_e32 v3, v0, attr0.y
    ps_bytes.extend_from_slice(&[0x01, 0x01, 0x0d, 0xc8]); // v_interp_p2_f32_e32 v3, v1, attr0.y
    ps_bytes.extend_from_slice(&[0x08, 0x0f, 0x9c, 0xf0, 0x02, 0x04, 0x40, 0x00]); // image_sample_lz
    ps_bytes.extend_from_slice(&[0x0f, 0x18, 0x00, 0xf8, 0x04, 0x05, 0x06, 0x07]); // exp mrt0
    ps_bytes.extend_from_slice(&[0x00, 0x00, 0x81, 0xbf]); // s_endpgm

    // 5. Compile through Xenora shader compiler pipeline:
    // gfx1030 binary -> xenora-decoder -> xenora-shader IR -> MSL
    let compiled = compile_graphics(Architecture::Gfx1030, vs_bytes, &ps_bytes)
        .expect("compile translated image_sample_lz graphics shader");

    assert!(compiled.ir.contains("sample_lz.2d.f32 tex0, samp0"));
    assert!(
        compiled
            .msl
            .contains("texture2d<float, access::sample> tex0 [[texture(0)]]")
    );
    assert!(compiled.msl.contains("sampler samp0 [[sampler(0)]]"));

    // 6. Set up a fullscreen triangle covering a 2x2 render viewport:
    // In Metal framebuffer layout, row 0 is at the top (NDC y = +1.0) and row 1 is at the bottom (NDC y = -1.0).
    // Mapping UV coordinates so top row samples V in [0.0..0.5] and bottom row samples V in [0.5..1.0]:
    // Vertex 0 (NDC [-1, -1], bottom-left)  -> UV (0.0, 1.0)
    // Vertex 1 (NDC [ 3, -1], bottom-right) -> UV (2.0, 1.0)
    // Vertex 2 (NDC [-1,  3], top-left)     -> UV (0.0, -1.0)
    // In the 2x2 render target:
    // Pixel (x=0, y=0, top-left row 0): center UV = (0.25, 0.25) -> Texel (0, 0) Red   [255,   0,   0, 255]
    // Pixel (x=1, y=0, top-right row 0): center UV = (0.75, 0.25) -> Texel (1, 0) Green [  0, 255,   0, 255]
    // Pixel (x=0, y=1, bottom-left row 1): center UV = (0.25, 0.75) -> Texel (0, 1) Blue  [  0,   0, 255, 255]
    // Pixel (x=1, y=1, bottom-right row 1): center UV = (0.75, 0.75) -> Texel (1, 1) White [255, 255, 255, 255]
    let uv_coords = [
        [0.0_f32, 1.0, 0.0, 1.0],
        [2.0, 1.0, 0.0, 1.0],
        [0.0, -1.0, 0.0, 1.0],
    ];

    let actual_pixels = gpu
        .render_rgba8_sampled(
            &compiled.msl,
            ENTRIES,
            &POSITIONS,
            &uv_coords,
            [2, 2],
            CLEAR,
            Some((&texture, &sampler)),
        )
        .expect("draw translated texture sampling pipeline on Apple GPU");

    // 7. Verify with independent CPU texture sampling reference
    let ref_desc = xenora_ref::texture_sampling::Rgba8TextureDesc::new_packed(2, 2, 1)
        .expect("valid CPU ref texture desc");
    let test_points = [
        [0.25_f32, 0.25], // pixel (0, 0)
        [0.75, 0.25],     // pixel (1, 0)
        [0.25, 0.75],     // pixel (0, 1)
        [0.75, 0.75],     // pixel (1, 1)
    ];

    let mut expected_pixels = Vec::new();
    for [u, v] in test_points {
        let cpu_sample =
            xenora_ref::texture_sampling::sample_rgba8_2d(&texels_level0, &ref_desc, 0, u, v)
                .expect("CPU reference sampling");
        expected_pixels.extend_from_slice(&cpu_sample);
    }

    assert_eq!(
        actual_pixels, expected_pixels,
        "GPU translated sampling output must bitwise match independent CPU sampling oracle"
    );

    println!(
        "device={} verified translated RDNA2 image_sample_lz against independent CPU reference on Apple Silicon GPU",
        gpu.device_name()
    );
}

/// One indexed translated scene with an identity-like exact MVP scale, four
/// triangles and a persistent depth attachment. The background quad samples
/// four texture quadrants; the foreground quad is nearer and samples the white
/// texel everywhere. Positions are binary-exact multiples transformed by an
/// exact power-of-two matrix, so the expected image and depth are independent
/// analytic facts rather than outputs copied from the implementation.
#[test]
fn translated_indexed_mvp_texture_depth_scene() {
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-mvp-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-sample-ps.bin"),
    )
    .expect("compile indexed MVP texture graphics fixture");
    assert_eq!(compiled.graphics_constant_buffer_bytes, [64, 0, 0, 0]);

    let gpu = context();
    let texels: [u8; 16] = [
        255, 0, 0, 255, // top-left red
        0, 255, 0, 255, // top-right green
        0, 0, 255, 255, // bottom-left blue
        255, 255, 255, 255, // bottom-right white
    ];
    let texture_desc = xenora_metal::texture_pipeline::Rgba8TextureDesc::new(2, 2, 1)
        .expect("valid texture dimensions");
    let texture = xenora_metal::texture_pipeline::MetalRgba8Texture::upload(
        gpu.device(),
        texture_desc,
        &[xenora_metal::texture_pipeline::Rgba8MipLevel::new_packed(
            0, 2, 2, &texels,
        )],
    )
    .expect("upload scene texture");
    let sampler = xenora_metal::sampler::MetalSampler::new(
        gpu.device(),
        xenora_texture::SamplerDesc::nearest_clamp(),
    )
    .expect("create nearest clamp sampler");

    // Object-space positions are exactly twice the intended clip positions;
    // the matrix halves x/y exactly. Vertices 0..3 are the background quad at
    // z=1/2 and vertices 4..7 are the foreground quad at z=1/4.
    // One oversized background triangle plus two foreground triangles. The
    // foreground rectangle is 255 pixels wide and 256 pixels high in the
    // 512x512 comparison target, so no triangle diagonal passes through a
    // pixel centre; the smaller 8x8 smoke target uses the same proportional
    // geometry only as a backend execution check.
    let positions = [
        [-2.0, -2.0, 0.5, 1.0],
        [6.0, -2.0, 0.5, 1.0],
        [-2.0, 6.0, 0.5, 1.0],
        [-1.0, -1.0, 0.25, 1.0],
        [0.9921875, -1.0, 0.25, 1.0],
        [-1.0, 1.0, 0.25, 1.0],
        [0.9921875, 1.0, 0.25, 1.0],
    ];
    let attributes = [
        [0.0, 1.0, 0.0, 1.0],
        [2.0, 1.0, 0.0, 1.0],
        [0.0, -1.0, 0.0, 1.0],
        [0.75, 0.75, 0.0, 1.0],
        [0.75, 0.75, 0.0, 1.0],
        [0.75, 0.75, 0.0, 1.0],
        [0.75, 0.75, 0.0, 1.0],
    ];
    let indices = [0_u16, 1, 2, 3, 4, 5, 5, 4, 6];
    let mut matrix = [0_u8; 256];
    for (index, value) in [
        0.5_f32, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
    .iter()
    .enumerate()
    {
        matrix[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }

    let output = gpu
        .render_translated_indexed(&xenora_metal::TranslatedIndexedScene {
            source: &compiled.msl,
            entries: ENTRIES,
            extent: [512, 512],
            clear_color: CLEAR,
            positions: &positions,
            attributes: &attributes,
            indices: xenora_metal::IndexBuffer::U16(&indices),
            start_index: 0,
            index_count: indices.len(),
            base_vertex: 0,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            sampled_textures: &[],
            texture: Some((&texture, &sampler)),
            vertex_constants: &[xenora_metal::TranslatedConstantBuffer {
                slot: 0,
                bytes: &matrix,
            }],
            fragment_constants: &[],
            depth: Some(xenora_metal::TranslatedDepth {
                clear: 1.0,
                compare: xenora_metal::DepthCompare::Less,
                write: true,
            }),
        })
        .expect("render translated indexed MVP texture depth scene");

    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let white = [255, 255, 255, 255];
    let mut expected = Vec::new();
    let mut expected_depth = Vec::new();
    for y in 0..512 {
        for x in 0..512 {
            let foreground = (128..383).contains(&x) && (128..384).contains(&y);
            let color = if foreground {
                white
            } else if y < 256 {
                if x < 256 { red } else { green }
            } else if x < 256 {
                blue
            } else {
                white
            };
            expected.extend_from_slice(&color);
            expected_depth.push(if foreground { 0.25 } else { 0.5 });
        }
    }
    assert_eq!(output.color, expected);
    assert_eq!(output.depth.as_deref(), Some(expected_depth.as_slice()));
    println!(
        "device={} checked 262144 colors and 262144 depth values from a translated indexed MVP texture scene",
        gpu.device_name()
    );
}

#[test]
fn translated_indexed_mrt_depth_stencil_load_blend_scissor() {
    use xenora_metal::{
        BlendFactor, BlendOperation, BlendState, ColorWriteMask, DepthCompare, IndexBuffer,
        TranslatedColorAttachment, TranslatedConstantBuffer, TranslatedDepthAttachment,
        TranslatedIndexedPass, TranslatedIndexedScene, TranslatedLoad, TranslatedStencilAttachment,
        TranslatedStencilFace, TranslatedStencilOperation,
    };
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-mrt-cbv-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-mrt4-depth-ps.bin"),
    )
    .expect("compile four MRT and depth exports");
    let gpu = context();
    let mut vertex = [[0u8; 256]; 4];
    let mut fragment = [[0u8; 256]; 4];
    let float_colors = [
        [1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 0.0],
    ];
    let put_float4 = |bytes: &mut [u8], offset: usize, values: [f32; 4]| {
        for (component, value) in values.into_iter().enumerate() {
            bytes[offset + component * 4..offset + component * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
    };
    // The four vertex buffers together translate the oversized triangle by
    // four clip-space units. Losing any binding displaces its right edge.
    for slot in 0..4 {
        put_float4(&mut vertex[slot], (slot + 1) * 16, [1.0, 0.0, 0.0, 0.0]);
        put_float4(&mut fragment[slot], slot * 16, float_colors[slot]);
    }
    let vertex_constants = std::array::from_fn::<_, 4, _>(|slot| TranslatedConstantBuffer {
        slot: slot as u8,
        bytes: &vertex[slot],
    });
    let fragment_constants = std::array::from_fn::<_, 4, _>(|slot| TranslatedConstantBuffer {
        slot: slot as u8,
        bytes: &fragment[slot],
    });
    let positions = POSITIONS.map(|[x, y, _, w]| [x - 4.0, y, 0.75, w]);
    let scene = TranslatedIndexedScene {
        source: &compiled.msl,
        entries: ENTRIES,
        extent: [4, 3],
        clear_color: CLEAR,
        positions: &positions,
        attributes: &[[0.0; 4]; 3],
        indices: IndexBuffer::U16(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 1,
        start_instance_location: 0,
        instances: None,
        sampled_textures: &[],
        texture: None,
        vertex_constants: &vertex_constants,
        fragment_constants: &fragment_constants,
        depth: None,
    };
    let keep = TranslatedStencilOperation::Keep;
    let face = TranslatedStencilFace {
        compare: DepthCompare::Always,
        fail: keep,
        depth_fail: TranslatedStencilOperation::IncrementClamp,
        pass: TranslatedStencilOperation::Replace,
    };
    let clears = [
        [3, 5, 7, 9],
        [11, 13, 17, 19],
        [23, 29, 31, 37],
        [41, 43, 47, 53],
    ];
    let colors = clears.map(|clear| TranslatedColorAttachment {
        load: TranslatedLoad::Clear(clear),
        blend: None,
        write_mask: ColorWriteMask::ALL,
    });
    let first = TranslatedIndexedPass {
        scene: &scene,
        colors: &colors,
        depth: Some(TranslatedDepthAttachment {
            load: TranslatedLoad::Clear(1.0),
            compare: DepthCompare::Less,
            write: true,
        }),
        stencil: Some(TranslatedStencilAttachment {
            load: TranslatedLoad::Clear(2),
            front: face,
            back: face,
            reference: 9,
            read_mask: 255,
            write_mask: 255,
        }),
        scissor: Some([1, 0, 4, 2]),
        front_counter_clockwise: false,
        vertex_constant_buffer_bytes: compiled.graphics_vertex_constant_buffer_bytes,
        fragment_constant_buffer_bytes: compiled.graphics_fragment_constant_buffer_bytes,
        writes_depth: compiled.graphics_writes_depth,
    };
    let actual_first = gpu
        .render_translated_indexed_pass(&first)
        .expect("first MRT draw");
    let source = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 255, 0],
    ];
    let covered = |i: usize| i % 4 >= 1 && i / 4 < 2;
    for (target, image) in actual_first.colors.iter().enumerate() {
        let expected = (0..12)
            .flat_map(|i| {
                if covered(i) {
                    source[target]
                } else {
                    clears[target]
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(*image, expected, "first target {target}");
    }
    assert_eq!(
        actual_first.depth.as_ref().unwrap(),
        &(0..12)
            .map(|i| if covered(i) { 0.5 } else { 1.0 })
            .collect::<Vec<_>>()
    );
    assert_eq!(
        actual_first.stencil.as_ref().unwrap(),
        &(0..12)
            .map(|i| if covered(i) { 9 } else { 2 })
            .collect::<Vec<_>>()
    );

    // The four distinct vertex CBV values shift both triangle boundaries
    // across pixel centers. Zeroing any one of those values changes coverage
    // even though MRTZ replaces the interpolated vertex depth.
    let small_triangle = [
        [-1.0, -1.0, 0.25, 1.0],
        [1.0, -1.0, 0.25, 1.0],
        [-1.0, 1.0, 0.25, 1.0],
    ];
    let shifts = [0.0625, 0.0703125, 0.078125, 0.0859375];
    for omitted in 0..=4 {
        let mut shift_data = [[0_u8; 256]; 4];
        for slot in 0..4 {
            let x = if slot == omitted { 0.0 } else { shifts[slot] };
            put_float4(&mut shift_data[slot], (slot + 1) * 16, [x, 0.0, 0.0, 0.0]);
        }
        let bindings = std::array::from_fn::<_, 4, _>(|slot| TranslatedConstantBuffer {
            slot: slot as u8,
            bytes: &shift_data[slot],
        });
        let shifted = TranslatedIndexedScene {
            extent: [4, 2],
            positions: &small_triangle,
            vertex_constants: &bindings,
            ..scene
        };
        let shifted_output = gpu
            .render_translated_indexed_pass(&TranslatedIndexedPass {
                scene: &shifted,
                scissor: None,
                stencil: None,
                ..first
            })
            .expect("vertex CBV coverage draw");
        // Full shift is 0.296875. Omitting any slot makes the shift at most
        // 0.234375. The triangle covers x >= -1 + shift and x+y <= shift;
        // the 4x2 pixel centers have x=-.75,-.25,.25,.75 and y=.5,-.5.
        let coverage = if omitted == 4 {
            [false, true, false, false, false, true, true, true]
        } else {
            [true, false, false, false, true, true, true, false]
        };
        for (target, image) in shifted_output.colors.iter().enumerate() {
            let expected = coverage
                .into_iter()
                .flat_map(|covered| {
                    if covered {
                        source[target]
                    } else {
                        clears[target]
                    }
                })
                .collect::<Vec<_>>();
            assert_eq!(
                *image, expected,
                "vertex slot omitted {omitted}, target {target}"
            );
        }
        assert_eq!(
            shifted_output.depth.unwrap(),
            coverage.map(|covered| if covered { 0.5 } else { 1.0 })
        );
    }

    // Reload all six images and use new stencil/depth tests; equal depth
    // fails on the previous region and increments stencil. The untouched
    // area passes, using distinct blend/mask state per color attachment.
    let blend = BlendState {
        source_rgb: BlendFactor::One,
        destination_rgb: BlendFactor::One,
        rgb_operation: BlendOperation::Add,
        source_alpha: BlendFactor::Zero,
        destination_alpha: BlendFactor::One,
        alpha_operation: BlendOperation::Add,
    };
    let blend_mask = ColorWriteMask {
        red: true,
        green: false,
        blue: true,
        alpha: false,
    };
    let loaded = std::array::from_fn::<_, 4, _>(|slot| TranslatedColorAttachment {
        load: TranslatedLoad::Load(&actual_first.colors[slot]),
        blend: (slot == 0).then_some(blend),
        write_mask: if slot == 1 {
            blend_mask
        } else {
            ColorWriteMask::ALL
        },
    });
    let second = TranslatedIndexedPass {
        colors: &loaded,
        depth: Some(TranslatedDepthAttachment {
            load: TranslatedLoad::Load(actual_first.depth.as_ref().unwrap()),
            compare: DepthCompare::Less,
            write: true,
        }),
        stencil: Some(TranslatedStencilAttachment {
            load: TranslatedLoad::Load(actual_first.stencil.as_ref().unwrap()),
            ..first.stencil.unwrap()
        }),
        scissor: None,
        ..first
    };
    let actual_second = gpu
        .render_translated_indexed_pass(&second)
        .expect("second MRT draw with loads");
    for (target, image) in actual_second.colors.iter().enumerate() {
        let expected = (0..12)
            .flat_map(|i| {
                if covered(i) {
                    source[target]
                } else {
                    match target {
                        0 => [255, clears[0][1], clears[0][2], clears[0][3]],
                        1 => [0, clears[1][1], 0, clears[1][3]],
                        _ => source[target],
                    }
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(*image, expected, "second target {target}");
    }
    assert_eq!(actual_second.depth.as_ref().unwrap(), &[0.5; 12]);
    assert_eq!(
        actual_second.stencil.as_ref().unwrap(),
        &(0..12)
            .map(|i| if covered(i) { 10 } else { 9 })
            .collect::<Vec<_>>()
    );
    let empty = gpu
        .render_translated_indexed_pass(&TranslatedIndexedPass {
            scissor: Some([1, 1, 1, 2]),
            ..second
        })
        .expect("empty scissor preserves each loaded attachment");
    assert_eq!(empty, actual_first);
    let depth_only = gpu
        .render_translated_indexed_pass(&TranslatedIndexedPass {
            stencil: None,
            ..second
        })
        .expect("reload and read back standalone D32Float");
    assert_eq!(depth_only.colors, actual_second.colors);
    assert_eq!(depth_only.depth, actual_second.depth);
    assert_eq!(depth_only.stencil, None);
    let mut malformed = loaded;
    malformed[2].load = TranslatedLoad::Load(&[0; 4]);
    assert!(
        gpu.render_translated_indexed_pass(&TranslatedIndexedPass {
            colors: &malformed,
            ..second
        })
        .is_err()
    );
    assert!(
        gpu.render_translated_indexed_pass(&TranslatedIndexedPass {
            depth: None,
            ..second
        })
        .is_err()
    );
    assert!(
        gpu.render_translated_indexed_pass(&TranslatedIndexedPass {
            stencil: Some(TranslatedStencilAttachment {
                load: TranslatedLoad::Load(&[0; 4]),
                ..second.stencil.unwrap()
            }),
            ..second
        })
        .is_err()
    );
    assert!(
        gpu.render_translated_indexed_pass(&TranslatedIndexedPass {
            colors: &[],
            ..second
        })
        .is_err()
    );
    assert!(
        gpu.render_translated_indexed_pass(&TranslatedIndexedPass {
            vertex_constant_buffer_bytes: [0; 4],
            ..second
        })
        .is_err()
    );
    assert!(
        gpu.render_translated_indexed_pass(&TranslatedIndexedPass {
            scissor: Some([0, 0, 5, 3]),
            ..second
        })
        .is_err()
    );
}

#[test]
fn translated_indexed_mrt_sample_and_stencil_faces() {
    use xenora_metal::{
        ColorWriteMask, DepthCompare, IndexBuffer, MetalRgba8Texture, MetalRgba8TextureDesc,
        MetalSampler, Rgba8MipLevel, TranslatedColorAttachment, TranslatedConstantBuffer,
        TranslatedIndexedPass, TranslatedIndexedScene, TranslatedLoad, TranslatedStencilAttachment,
        TranslatedStencilFace, TranslatedStencilOperation,
    };
    let compiled = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin"),
        include_bytes!("../../../../fixtures/rdna2/x9-mrt-sample-ps.bin"),
    )
    .expect("compile sampled MRT pixel fixture");
    let gpu = context();
    let texels = [173, 41, 251, 79];
    let texture = MetalRgba8Texture::upload(
        gpu.device(),
        MetalRgba8TextureDesc::new(1, 1, 1).unwrap(),
        &[Rgba8MipLevel::new_packed(0, 1, 1, &texels)],
    )
    .unwrap();
    let sampler =
        MetalSampler::new(gpu.device(), xenora_texture::SamplerDesc::nearest_clamp()).unwrap();
    let mut cbv = [0_u8; 256];
    for (component, value) in [0.0_f32, 1.0, 0.0, 1.0].into_iter().enumerate() {
        cbv[16 + component * 4..20 + component * 4].copy_from_slice(&value.to_le_bytes());
    }
    let bindings = [TranslatedConstantBuffer {
        slot: 1,
        bytes: &cbv,
    }];
    let scene = TranslatedIndexedScene {
        source: &compiled.msl,
        entries: ENTRIES,
        extent: [4, 3],
        clear_color: CLEAR,
        positions: &POSITIONS,
        attributes: &[[0.5, 0.5, 0.0, 1.0]; 3],
        indices: IndexBuffer::U32(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 1,
        start_instance_location: 0,
        instances: None,
        sampled_textures: &[],
        texture: Some((&texture, &sampler)),
        vertex_constants: &[],
        fragment_constants: &bindings,
        depth: None,
    };
    let colors = [TranslatedColorAttachment {
        load: TranslatedLoad::Clear(CLEAR),
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }; 2];
    let keep = TranslatedStencilOperation::Keep;
    for front_counter_clockwise in [false, true] {
        let pass = TranslatedIndexedPass {
            scene: &scene,
            colors: &colors,
            depth: None,
            stencil: Some(TranslatedStencilAttachment {
                load: TranslatedLoad::Clear(0xa3),
                front: TranslatedStencilFace {
                    compare: DepthCompare::Equal,
                    fail: keep,
                    depth_fail: keep,
                    pass: TranslatedStencilOperation::Replace,
                },
                back: TranslatedStencilFace {
                    compare: DepthCompare::Never,
                    fail: TranslatedStencilOperation::Invert,
                    depth_fail: keep,
                    pass: keep,
                },
                reference: 0x63,
                read_mask: 0x0f,
                write_mask: 0xf0,
            }),
            scissor: None,
            front_counter_clockwise,
            vertex_constant_buffer_bytes: compiled.graphics_vertex_constant_buffer_bytes,
            fragment_constant_buffer_bytes: compiled.graphics_fragment_constant_buffer_bytes,
            writes_depth: compiled.graphics_writes_depth,
        };
        let wrong_stage = TranslatedIndexedScene {
            vertex_constants: &bindings,
            fragment_constants: &[],
            ..scene
        };
        assert!(
            gpu.render_translated_indexed_pass(&TranslatedIndexedPass {
                scene: &wrong_stage,
                vertex_constant_buffer_bytes: compiled.graphics_fragment_constant_buffer_bytes,
                fragment_constant_buffer_bytes: [0; 4],
                ..pass
            })
            .is_err(),
            "reflection rejects stage-swapped CBVs even with matching sizes"
        );
        let actual = gpu
            .render_translated_indexed_pass(&pass)
            .expect("sampled draw with stencil face state");
        // The reference compares the same low nibble (3). The front pass
        // writes high nibble 6; back stencil failure inverts just high nibble A.
        // The triangle is counterclockwise when viewed on the render target.
        if !front_counter_clockwise {
            assert_eq!(actual.colors, vec![CLEAR.repeat(12); 2]);
        } else {
            assert_eq!(
                actual.colors,
                vec![texels.repeat(12), [0, 255, 0, 255].repeat(12)]
            );
        }
        assert_eq!(
            actual.stencil.unwrap(),
            vec![if front_counter_clockwise { 0x63 } else { 0x53 }; 12]
        );
    }
}

#[test]
fn translated_draw_adapter_preserves_loaded_colors_and_fractional_blend() {
    use xenora_ref::blend::{RefBlend, RefBlendFactor, RefBlendOperation};
    use xenora_ref::depth::CompareFunction;
    use xenora_ref::graphics::{
        RefAttachment, RefColorTarget, RefConstantBuffer, RefDepthTarget, RefScissor,
        RefStencilFace, RefStencilOperation, RefStencilTarget, RefTranslatedDraw,
    };
    use xenora_ref::indexed::RefIndices;

    let vs = include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin");
    let ps = include_bytes!("../../../../fixtures/rdna2/x9-mrt-sample-ps.bin");
    let compiled =
        compile_graphics(Architecture::Gfx1030, vs, ps).expect("compile sampled MRT pair");
    let gpu = context();
    let mut cbv = [0; 256];
    for (component, value) in [0.25_f32, 0.5, 0.75, 0.25].into_iter().enumerate() {
        cbv[16 + component * 4..20 + component * 4].copy_from_slice(&value.to_le_bytes());
    }
    let destination = [[32, 64, 96, 160]; 12];
    let texels = [83, 17, 131, 199];
    let face = RefStencilFace {
        compare: CompareFunction::Equal,
        fail: RefStencilOperation::Keep,
        depth_fail: RefStencilOperation::Keep,
        pass: RefStencilOperation::IncrementWrap,
    };
    let draw = RefTranslatedDraw {
        vertex_shader: vs,
        pixel_shader: ps,
        extent: [4, 3],
        positions: &POSITIONS,
        attributes: &[[0.5, 0.5, 0.0, 1.0]; 3],
        indices: RefIndices::U16(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 1,
        start_instance_location: 0,
        instances: None,
        sampled_textures: &[],
        vertex_sampled_textures: &[],
        raster: xenora_ref::graphics::RefRasterState::default(),
        texture: Some((&texels, 1, 1)),
        vertex_constant_buffers: &[],
        pixel_constant_buffers: &[RefConstantBuffer {
            slot: 1,
            bytes: &cbv,
        }],
        colors: &[
            RefColorTarget {
                format: xenora_ref::graphics::RefColorFormat::Rgba8Unorm,
                initial: RefAttachment::Clear(CLEAR),
                blend: None,
                mask: [true, false, true, true],
            },
            RefColorTarget {
                format: xenora_ref::graphics::RefColorFormat::Rgba8Unorm,
                initial: RefAttachment::Load(&destination),
                blend: Some(RefBlend {
                    source_rgb: RefBlendFactor::SourceAlpha,
                    destination_rgb: RefBlendFactor::OneMinusSourceAlpha,
                    rgb_operation: RefBlendOperation::Add,
                    source_alpha: RefBlendFactor::One,
                    destination_alpha: RefBlendFactor::Zero,
                    alpha_operation: RefBlendOperation::Add,
                }),
                mask: [true; 4],
            },
        ],
        depth: Some(RefDepthTarget {
            initial: RefAttachment::Load(&[1.0; 12]),
            compare: CompareFunction::Less,
            write: true,
        }),
        stencil: Some(RefStencilTarget {
            initial: RefAttachment::Load(&[255; 12]),
            reference: 255,
            read_mask: 255,
            write_mask: 255,
            front: face,
            back: face,
        }),
        scissor: Some(RefScissor {
            left: 0,
            top: 1,
            right: 2,
            bottom: 3,
        }),
        front_counter_clockwise: true,
    };
    let actual = gpu
        .render_translated_draw(
            &compiled.msl,
            ENTRIES,
            &draw,
            compiled.graphics_vertex_constant_buffer_bytes,
            compiled.graphics_fragment_constant_buffer_bytes,
            compiled.graphics_writes_depth,
        )
        .expect("native draw adapter");
    let covered = |pixel: usize| pixel % 4 < 2 && pixel / 4 >= 1;
    // Alpha blends the RGB in floating point. The resulting byte-space
    // values (39.9375, 79.875, 119.8125, 63.75) round to (40,80,120,64).
    let sampled = [texels[0], CLEAR[1], texels[2], texels[3]];
    let color0 = (0..12)
        .map(|pixel| if covered(pixel) { sampled } else { CLEAR })
        .collect::<Vec<_>>();
    let color1 = (0..12)
        .map(|pixel| {
            if covered(pixel) {
                [40, 80, 120, 64]
            } else {
                destination[pixel]
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(actual.colors, vec![color0, color1]);
    assert_eq!(
        actual.depth.unwrap(),
        (0..12)
            .map(|pixel| if covered(pixel) { 0.5 } else { 1.0 })
            .collect::<Vec<_>>()
    );
    assert_eq!(
        actual.stencil.unwrap(),
        (0..12)
            .map(|pixel| if covered(pixel) { 0 } else { 255 })
            .collect::<Vec<_>>()
    );
}
#[test]
fn translated_draw_adapter_stencil_operations_and_comparisons() {
    use xenora_ref::depth::CompareFunction;
    use xenora_ref::graphics::{
        RefAttachment, RefColorTarget, RefConstantBuffer, RefDepthTarget, RefStencilFace,
        RefStencilOperation, RefStencilTarget, RefTranslatedDraw,
    };
    use xenora_ref::indexed::RefIndices;

    let vs = include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin");
    let ps = include_bytes!("../../../../fixtures/rdna2/x9-mrt-sample-ps.bin");
    let compiled = compile_graphics(Architecture::Gfx1030, vs, ps).unwrap();
    let gpu = context();
    let texels = [173, 41, 251, 79];
    let green = [0, 255, 0, 255];
    let mut cbv = [0; 256];
    for (component, value) in [0.0_f32, 1.0, 0.0, 1.0].into_iter().enumerate() {
        cbv[16 + component * 4..20 + component * 4].copy_from_slice(&value.to_le_bytes());
    }
    let draw = RefTranslatedDraw {
        vertex_shader: vs,
        pixel_shader: ps,
        extent: [4, 2],
        positions: &POSITIONS,
        attributes: &[[0.5, 0.5, 0.0, 1.0]; 3],
        indices: RefIndices::U16(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 1,
        start_instance_location: 0,
        instances: None,
        sampled_textures: &[],
        vertex_sampled_textures: &[],
        raster: xenora_ref::graphics::RefRasterState::default(),
        texture: Some((&texels, 1, 1)),
        vertex_constant_buffers: &[],
        pixel_constant_buffers: &[RefConstantBuffer {
            slot: 1,
            bytes: &cbv,
        }],
        colors: &[RefColorTarget {
            format: xenora_ref::graphics::RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear(CLEAR),
            blend: None,
            mask: [true; 4],
        }; 2],
        depth: Some(RefDepthTarget {
            initial: RefAttachment::Clear(1.0),
            compare: CompareFunction::Less,
            write: true,
        }),
        stencil: None,
        scissor: None,
        front_counter_clockwise: true,
    };
    let render = |draw: &RefTranslatedDraw<'_>| {
        gpu.render_translated_draw(
            &compiled.msl,
            ENTRIES,
            draw,
            compiled.graphics_vertex_constant_buffer_bytes,
            compiled.graphics_fragment_constant_buffer_bytes,
            compiled.graphics_writes_depth,
        )
        .expect("native stencil draw")
    };
    let initial = [0x00, 0xff, 0x3f, 0x40, 0x7f, 0x80, 0xa5, 0x5a];
    // Explicit known answers include both boundaries, carry and borrow across
    // a nibble, and nontrivial bits. All fragments pass depth and stencil.
    use RefStencilOperation as Op;
    for (operation, expected) in [
        (Op::Keep, [0x00, 0xff, 0x3f, 0x40, 0x7f, 0x80, 0xa5, 0x5a]),
        (Op::Zero, [0x00; 8]),
        (Op::Replace, [0x63; 8]),
        (
            Op::IncrementClamp,
            [0x01, 0xff, 0x40, 0x41, 0x80, 0x81, 0xa6, 0x5b],
        ),
        (
            Op::DecrementClamp,
            [0x00, 0xfe, 0x3e, 0x3f, 0x7e, 0x7f, 0xa4, 0x59],
        ),
        (Op::Invert, [0xff, 0x00, 0xc0, 0xbf, 0x80, 0x7f, 0x5a, 0xa5]),
        (
            Op::IncrementWrap,
            [0x01, 0x00, 0x40, 0x41, 0x80, 0x81, 0xa6, 0x5b],
        ),
        (
            Op::DecrementWrap,
            [0xff, 0xfe, 0x3e, 0x3f, 0x7e, 0x7f, 0xa4, 0x59],
        ),
    ] {
        let face = RefStencilFace {
            compare: CompareFunction::Always,
            fail: Op::Keep,
            depth_fail: Op::Keep,
            pass: operation,
        };
        let actual = render(&RefTranslatedDraw {
            stencil: Some(RefStencilTarget {
                initial: RefAttachment::Load(&initial),
                reference: 0x63,
                read_mask: 0xff,
                write_mask: 0xff,
                front: face,
                back: face,
            }),
            ..draw
        });
        assert_eq!(
            actual.colors,
            vec![vec![texels; 8], vec![green; 8]],
            "{operation:?}"
        );
        assert_eq!(actual.depth.unwrap(), [0.5; 8], "{operation:?}");
        assert_eq!(actual.stencil.unwrap(), expected, "{operation:?}");
    }

    // Reference 0x63 compares only its low nibble against 2, 3, 4, 3
    // in each row. The top row passes depth and the bottom row fails it.
    // Each stencil branch changes only the upper nibble, with distinct
    // operations: zero on stencil failure, invert on depth failure and
    // replace on success. Depth/colour readback also distinguishes the paths.
    let initial = [0xa2, 0xb3, 0xc4, 0xd3, 0xa2, 0xb3, 0xc4, 0xd3];
    let initial_depth = [1.0, 1.0, 1.0, 1.0, 0.25, 0.25, 0.25, 0.25];
    use CompareFunction as Compare;
    for (compare, passes, expected_stencil) in [
        (
            Compare::Never,
            [false, false, false, false],
            [0x02, 0x03, 0x04, 0x03, 0x02, 0x03, 0x04, 0x03],
        ),
        (
            Compare::Less,
            [false, false, true, false],
            [0x02, 0x03, 0x64, 0x03, 0x02, 0x03, 0x34, 0x03],
        ),
        (
            Compare::Equal,
            [false, true, false, true],
            [0x02, 0x63, 0x04, 0x63, 0x02, 0x43, 0x04, 0x23],
        ),
        (
            Compare::LessEqual,
            [false, true, true, true],
            [0x02, 0x63, 0x64, 0x63, 0x02, 0x43, 0x34, 0x23],
        ),
        (
            Compare::Greater,
            [true, false, false, false],
            [0x62, 0x03, 0x04, 0x03, 0x52, 0x03, 0x04, 0x03],
        ),
        (
            Compare::NotEqual,
            [true, false, true, false],
            [0x62, 0x03, 0x64, 0x03, 0x52, 0x03, 0x34, 0x03],
        ),
        (
            Compare::GreaterEqual,
            [true, true, false, true],
            [0x62, 0x63, 0x04, 0x63, 0x52, 0x43, 0x04, 0x23],
        ),
        (
            Compare::Always,
            [true, true, true, true],
            [0x62, 0x63, 0x64, 0x63, 0x52, 0x43, 0x34, 0x23],
        ),
    ] {
        let face = RefStencilFace {
            compare,
            fail: Op::Zero,
            depth_fail: Op::Invert,
            pass: Op::Replace,
        };
        let actual = render(&RefTranslatedDraw {
            depth: Some(RefDepthTarget {
                initial: RefAttachment::Load(&initial_depth),
                ..draw.depth.unwrap()
            }),
            stencil: Some(RefStencilTarget {
                initial: RefAttachment::Load(&initial),
                reference: 0x63,
                read_mask: 0x0f,
                write_mask: 0xf0,
                front: face,
                back: face,
            }),
            ..draw
        });
        let color = |pixel| {
            (0..8)
                .map(|i| if i < 4 && passes[i] { pixel } else { CLEAR })
                .collect::<Vec<_>>()
        };
        let expected_depth = std::array::from_fn::<_, 8, _>(|i| {
            if i < 4 && passes[i] {
                0.5
            } else {
                initial_depth[i]
            }
        });
        assert_eq!(
            actual.colors,
            vec![color(texels), color(green)],
            "{compare:?}"
        );
        assert_eq!(actual.depth.unwrap(), expected_depth, "{compare:?}");
        assert_eq!(actual.stencil.unwrap(), expected_stencil, "{compare:?}");
    }
}

#[test]
fn indexed_instances_use_absolute_instance_id_and_native_mips() {
    use xenora_metal::{
        IndexBuffer, MetalBcTexture, MetalRgba8Texture, MetalRgba8TextureDesc, MetalSampler,
        Rgba8MipLevel, TranslatedIndexedScene, TranslatedSampledTexture,
    };
    use xenora_texture::{AddressMode, SamplerDesc};

    let gpu = context();
    // Original compressed blocks, not decoded RGBA8. All BC1 indices select
    // endpoint zero. The three logical levels are red, green and blue.
    let mut blocks = vec![0; 32 + 8 + 8];
    for block in blocks[..32].as_chunks_mut::<8>().0 {
        block[..2].copy_from_slice(&0xf800_u16.to_le_bytes());
    }
    blocks[32..34].copy_from_slice(&0x07e0_u16.to_le_bytes());
    blocks[40..42].copy_from_slice(&0x001f_u16.to_le_bytes());
    let bc = MetalBcTexture::upload_bc1(gpu.device(), 8, 8, 3, &blocks).unwrap();
    let rgba = MetalRgba8Texture::upload(
        gpu.device(),
        MetalRgba8TextureDesc::new(2, 2, 2).unwrap(),
        &[
            Rgba8MipLevel::new_packed(0, 2, 2, &[255; 16]),
            Rgba8MipLevel::new_packed(1, 1, 1, &[0, 0, 255, 255]),
        ],
    )
    .unwrap();
    let sampler = MetalSampler::new(
        gpu.device(),
        SamplerDesc {
            address_u: AddressMode::Wrap,
            address_v: AddressMode::Mirror,
            ..SamplerDesc::nearest_clamp()
        },
    )
    .unwrap();
    let sampled = [
        TranslatedSampledTexture {
            slot: 0,
            texture: bc.raw(),
            sampler: &sampler,
            lod_bias: 1.0,
        },
        TranslatedSampledTexture {
            slot: 1,
            texture: rgba.raw(),
            sampler: &sampler,
            lod_bias: 0.0,
        },
    ];
    let source = r"
#include <metal_stdlib>
using namespace metal;
struct V { float4 position [[position]]; float2 uv; uint id [[flat]]; };
vertex V instanced(uint vertex_id [[vertex_id]], uint instance_id [[instance_id]],
                  device const float4* positions [[buffer(0)]],
                  device const float4* instances [[buffer(6)]]) {
    float4 position = positions[vertex_id];
    position.x = position.x * 0.5 + instances[instance_id].x;
    return V { position, float2(1.5, -0.5), instance_id };
}
fragment float4 sampled(V in [[stage_in]], texture2d<float, access::sample> tex0 [[texture(0)]],
                        texture2d<float, access::sample> tex1 [[texture(1)]],
                        sampler samp0 [[sampler(0)]], sampler samp1 [[sampler(1)]],
                        constant float* xenora_lod_bias [[buffer(4)]]) {
    return in.id == 1
        ? tex0.sample(samp0, in.uv, level(xenora_lod_bias[0]))
        : tex1.sample(samp1, in.uv, level(float(in.id - 1) + xenora_lod_bias[1]));
}
";
    // Two rectangles, using one index buffer and the nonzero base instance.
    let positions = [
        [-1.0, -1.0, 0.5, 1.0],
        [1.0, -1.0, 0.5, 1.0],
        [-1.0, 1.0, 0.5, 1.0],
        [1.0, 1.0, 0.5, 1.0],
    ];
    let instances = [
        [3.0, 0.0, 0.0, 0.0],
        [-0.5, 0.0, 0.0, 0.0],
        [0.5, 0.0, 0.0, 0.0],
    ];
    let scene = TranslatedIndexedScene {
        source,
        entries: ["instanced", "sampled"],
        extent: [4, 2],
        clear_color: CLEAR,
        positions: &positions,
        attributes: &[[0.0; 4]; 4],
        indices: IndexBuffer::U16(&[0, 1, 2, 2, 1, 3]),
        start_index: 0,
        index_count: 6,
        base_vertex: 0,
        instance_count: 2,
        start_instance_location: 1,
        instances: Some(&instances),
        sampled_textures: &sampled,
        texture: None,
        vertex_constants: &[],
        fragment_constants: &[],
        depth: None,
    };
    let expected = [
        [0, 255, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [0, 0, 255, 255],
    ]
    .concat()
    .repeat(2);
    assert_eq!(
        gpu.render_translated_indexed(&scene).unwrap().color,
        expected
    );
    let no_op = TranslatedIndexedScene {
        instance_count: 0,
        ..scene
    };
    assert_eq!(
        gpu.render_translated_indexed(&no_op).unwrap().color,
        CLEAR.repeat(8)
    );
    let invalid = TranslatedIndexedScene {
        instance_count: 3,
        ..scene
    };
    assert!(gpu.render_translated_indexed(&invalid).is_err());
    let missing_stream = TranslatedIndexedScene {
        instances: None,
        ..scene
    };
    assert!(gpu.render_translated_indexed(&missing_stream).is_err());
    let missing_texture = TranslatedIndexedScene {
        sampled_textures: &sampled[..1],
        ..scene
    };
    assert!(gpu.render_translated_indexed(&missing_texture).is_err());
}

#[test]
fn compiled_instancing_and_explicit_mips_match_reference() {
    use xenora_ref::depth::CompareFunction;
    use xenora_ref::graphics::{
        RefAttachment, RefColorTarget, RefConstantBuffer, RefDepthTarget, RefGraphicsSampler,
        RefGraphicsTexture, RefGraphicsTextureFormat, RefTranslatedDraw, render_translated_draw,
    };
    use xenora_ref::indexed::RefIndices;

    let vs = include_bytes!("../../../../fixtures/rdna2/x9-instanced-vs.bin");
    let ps = include_bytes!("../../../../fixtures/rdna2/x9-multi-sample-ps.bin");
    let compiled = compile_graphics(Architecture::Gfx1030, vs, ps).unwrap();
    let gpu = context();
    let positions = [
        [-1.0, 0.25, 0.25, 1.0],
        [-0.5, 0.25, 0.25, 1.0],
        [-0.75, 0.875, 0.25, 1.0],
    ];
    let instances = [[0.0; 4], [0.5, 0.0, 0.0, 0.0], [1.0, 0.0, 1.0, 0.0]];
    let rgba = [
        255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255,
    ];
    let bc1 = [0x1f, 0, 0, 0, 0, 0, 0, 0];
    let textures = [
        RefGraphicsTexture {
            dimension: xenora_ref::graphics::RefTextureDimension::D2,
            slot: 0,
            format: RefGraphicsTextureFormat::Rgba8Unorm,
            width: 2,
            height: 2,
            mips: 2,
            bytes: &rgba,
            sampler: RefGraphicsSampler {
                address_u: 1,
                address_v: 2,
                ..RefGraphicsSampler::point_clamp()
            },
        },
        RefGraphicsTexture {
            dimension: xenora_ref::graphics::RefTextureDimension::D2,
            slot: 1,
            format: RefGraphicsTextureFormat::Bc1Unorm,
            width: 2,
            height: 2,
            mips: 1,
            bytes: &bc1,
            sampler: RefGraphicsSampler::point_clamp(),
        },
    ];
    let mut matrix = [0_u8; 256];
    matrix[..4].copy_from_slice(&1.0_f32.to_le_bytes());
    matrix[12..16].copy_from_slice(&1.0_f32.to_le_bytes());
    let constants = [
        RefConstantBuffer {
            slot: 0,
            bytes: &matrix,
        },
        RefConstantBuffer {
            slot: 1,
            bytes: &[0; 256],
        },
    ];
    let draw = RefTranslatedDraw {
        vertex_shader: vs,
        pixel_shader: ps,
        extent: [4, 2],
        positions: &positions,
        attributes: &[[1.25, -0.25, 0.0, 1.0]; 3],
        indices: RefIndices::U16(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 2,
        start_instance_location: 1,
        instances: Some(&instances),
        texture: None,
        sampled_textures: &textures,
        vertex_sampled_textures: &[],
        raster: xenora_ref::graphics::RefRasterState::default(),
        vertex_constant_buffers: &constants,
        pixel_constant_buffers: &[],
        colors: &[RefColorTarget {
            format: xenora_ref::graphics::RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear(CLEAR),
            blend: None,
            mask: [true; 4],
        }; 2],
        depth: Some(RefDepthTarget {
            initial: RefAttachment::Clear(1.0),
            compare: CompareFunction::Less,
            write: true,
        }),
        stencil: None,
        scissor: None,
        front_counter_clockwise: false,
    };
    let actual = gpu
        .render_translated_draw(
            &compiled.msl,
            ENTRIES,
            &draw,
            compiled.graphics_vertex_constant_buffer_bytes,
            compiled.graphics_fragment_constant_buffer_bytes,
            compiled.graphics_writes_depth,
        )
        .unwrap();
    let expected = render_translated_draw(&draw).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(actual.colors[0][1], [255, 0, 0, 255]);
    assert_eq!(actual.colors[0][2], [0, 255, 0, 255]);
    assert_eq!(actual.colors[1][1], [0, 0, 255, 255]);
}

#[test]
fn compiled_gradient_and_gather_use_distinct_mip_rules() {
    use xenora_ref::graphics::{
        RefAttachment, RefColorTarget, RefGraphicsSampler, RefGraphicsTexture,
        RefGraphicsTextureFormat, RefTranslatedDraw, render_translated_draw,
    };
    use xenora_ref::indexed::RefIndices;

    let vs = include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin");
    let ps = include_bytes!("../../../../fixtures/rdna2/x9-sample-d-gather-resinfo-ps.bin");
    let compiled = compile_graphics(Architecture::Gfx1030, vs, ps).unwrap();
    // At the center of each pixel the UV is (x/4 + 5/32, y/4 + 5/32).
    // Adjacent pixels have gradients (1/4,0) and (0,1/4), matching the
    // explicit SampleD operands. For an 8x8 image that selects mip 1.
    let attributes = [
        [0.03125, 1.03125, 0.0, 1.0],
        [2.03125, 1.03125, 0.0, 1.0],
        [0.03125, -0.96875, 0.0, 1.0],
    ];
    let mut mip_chain = [255, 0, 0, 255].repeat(64);
    mip_chain.extend([0, 255, 0, 255].repeat(16));
    mip_chain.extend([0, 0, 255, 255].repeat(4));
    let textures = [
        RefGraphicsTexture {
            dimension: xenora_ref::graphics::RefTextureDimension::D2,
            slot: 0,
            format: RefGraphicsTextureFormat::Rgba8Unorm,
            width: 8,
            height: 8,
            mips: 3,
            bytes: &mip_chain,
            sampler: RefGraphicsSampler::point_clamp(),
        },
        RefGraphicsTexture {
            dimension: xenora_ref::graphics::RefTextureDimension::D2,
            slot: 1,
            format: RefGraphicsTextureFormat::Rgba8Unorm,
            width: 8,
            height: 8,
            mips: 3,
            bytes: &mip_chain,
            sampler: RefGraphicsSampler {
                min_lod: 1.0,
                max_lod: 2.0,
                ..RefGraphicsSampler::point_clamp()
            },
        },
        RefGraphicsTexture {
            dimension: xenora_ref::graphics::RefTextureDimension::D2,
            slot: 2,
            format: RefGraphicsTextureFormat::Rgba8Unorm,
            width: 8,
            height: 8,
            mips: 3,
            bytes: &mip_chain,
            sampler: RefGraphicsSampler::point_clamp(),
        },
    ];
    let draw = RefTranslatedDraw {
        vertex_shader: vs,
        pixel_shader: ps,
        extent: [4, 4],
        positions: &POSITIONS,
        attributes: &attributes,
        indices: RefIndices::U16(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 1,
        start_instance_location: 0,
        instances: None,
        texture: None,
        sampled_textures: &textures,
        vertex_sampled_textures: &[],
        raster: xenora_ref::graphics::RefRasterState::default(),
        vertex_constant_buffers: &[],
        pixel_constant_buffers: &[],
        colors: &[RefColorTarget {
            format: xenora_ref::graphics::RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear(CLEAR),
            blend: None,
            mask: [true; 4],
        }; 3],
        depth: None,
        stencil: None,
        scissor: None,
        front_counter_clockwise: false,
    };
    let expected = render_translated_draw(&draw).unwrap();
    let gpu = context();
    // The driver's reflected resource list may change when identical shader
    // pipelines are reused. Every invocation must still bind the full ABI.
    for _ in 0..4 {
        let actual = gpu
            .render_translated_draw(
                &compiled.msl,
                ENTRIES,
                &draw,
                compiled.graphics_vertex_constant_buffer_bytes,
                compiled.graphics_fragment_constant_buffer_bytes,
                compiled.graphics_writes_depth,
            )
            .unwrap();
        assert_eq!(actual, expected);
        assert_eq!(actual.colors[0], vec![[0, 255, 0, 255]; 16]);
        // The implicit gradient AND sampler minLOD would each select green.
        // Gather instead reads the red component at view level zero.
        assert_eq!(actual.colors[1], vec![[255; 4]; 16]);
        assert_eq!(actual.colors[2], vec![[255, 255, 255, 96]; 16]);
    }
    let missing = RefTranslatedDraw {
        sampled_textures: &textures[..1],
        ..draw
    };
    assert!(
        gpu.render_translated_draw(
            &compiled.msl,
            ENTRIES,
            &missing,
            compiled.graphics_vertex_constant_buffer_bytes,
            compiled.graphics_fragment_constant_buffer_bytes,
            compiled.graphics_writes_depth,
        )
        .unwrap_err()
        .to_string()
        .contains("missing declared sampled resource")
    );
}

#[test]
fn compiled_bc1_intermediate_palette_and_transparency() {
    use xenora_ref::graphics::{
        RefAttachment, RefColorTarget, RefGraphicsSampler, RefGraphicsTexture,
        RefGraphicsTextureFormat, RefTranslatedDraw, render_translated_draw,
    };
    use xenora_ref::indexed::RefIndices;

    let vs = include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin");
    let ps = include_bytes!("../../../../fixtures/rdna2/x9-sample-ps.bin");
    let compiled = compile_graphics(Architecture::Gfx1030, vs, ps).unwrap();
    // Left block: RGB565 red then blue, selectors 2 and 3 alternate.
    // Right block: RGB565 black then dark red (8,0,0), selectors 2 and 3
    // alternate. The three-color palette's selector 3 is transparent.
    let blocks = [
        0x00, 0xf8, 0x1f, 0x00, 0xee, 0xee, 0xee, 0xee, 0x00, 0x00, 0x00, 0x08, 0xee, 0xee, 0xee,
        0xee,
    ];
    let textures = [RefGraphicsTexture {
        dimension: xenora_ref::graphics::RefTextureDimension::D2,
        slot: 0,
        format: RefGraphicsTextureFormat::Bc1Unorm,
        width: 8,
        height: 4,
        mips: 1,
        bytes: &blocks,
        sampler: RefGraphicsSampler::point_clamp(),
    }];
    let draw = RefTranslatedDraw {
        vertex_shader: vs,
        pixel_shader: ps,
        extent: [8, 4],
        positions: &POSITIONS,
        attributes: &[
            [0.0, 1.0, 0.0, 1.0],
            [2.0, 1.0, 0.0, 1.0],
            [0.0, -1.0, 0.0, 1.0],
        ],
        indices: RefIndices::U16(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 1,
        start_instance_location: 0,
        instances: None,
        texture: None,
        sampled_textures: &textures,
        vertex_sampled_textures: &[],
        raster: xenora_ref::graphics::RefRasterState::default(),
        vertex_constant_buffers: &[],
        pixel_constant_buffers: &[],
        colors: &[RefColorTarget {
            format: xenora_ref::graphics::RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear(CLEAR),
            blend: None,
            mask: [true; 4],
        }],
        depth: None,
        stencil: None,
        scissor: None,
        front_counter_clockwise: false,
    };
    let actual = context()
        .render_translated_draw(
            &compiled.msl,
            ENTRIES,
            &draw,
            compiled.graphics_vertex_constant_buffer_bytes,
            compiled.graphics_fragment_constant_buffer_bytes,
            compiled.graphics_writes_depth,
        )
        .unwrap();
    assert_eq!(actual, render_translated_draw(&draw).unwrap());
    let row = [
        [170, 0, 85, 255],
        [85, 0, 170, 255],
        [170, 0, 85, 255],
        [85, 0, 170, 255],
        [4, 0, 0, 255],
        [0; 4],
        [4, 0, 0, 255],
        [0; 4],
    ];
    assert_eq!(actual.colors[0], row.repeat(4));
}

#[test]
fn compiled_invalid_sample_refuses_cpu_and_native_readback() {
    use xenora_metal::{MetalRgba8Texture, MetalRgba8TextureDesc, MetalSampler, Rgba8MipLevel};
    use xenora_ref::graphics::{
        RefAttachment, RefColorTarget, RefTranslatedDraw, render_translated_draw,
    };
    use xenora_ref::indexed::RefIndices;

    let vs = include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin");
    let ps = include_bytes!("../../../../fixtures/rdna2/x9-invalid-sample-ps.bin");
    let compiled = compile_graphics(Architecture::Gfx1030, vs, ps).unwrap();
    let rgba = [255, 0, 0, 255];
    let draw = RefTranslatedDraw {
        vertex_shader: vs,
        pixel_shader: ps,
        extent: [4, 4],
        positions: &POSITIONS,
        attributes: &[[0.0; 4]; 3],
        indices: RefIndices::U16(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 1,
        start_instance_location: 0,
        instances: None,
        texture: Some((&rgba, 1, 1)),
        sampled_textures: &[],
        vertex_sampled_textures: &[],
        raster: xenora_ref::graphics::RefRasterState::default(),
        vertex_constant_buffers: &[],
        pixel_constant_buffers: &[],
        colors: &[RefColorTarget {
            format: xenora_ref::graphics::RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear(CLEAR),
            blend: None,
            mask: [true; 4],
        }],
        depth: None,
        stencil: None,
        scissor: None,
        front_counter_clockwise: false,
    };
    assert!(render_translated_draw(&draw).is_err());
    let gpu = context();
    let error = gpu
        .render_translated_draw(
            &compiled.msl,
            ENTRIES,
            &draw,
            compiled.graphics_vertex_constant_buffer_bytes,
            compiled.graphics_fragment_constant_buffer_bytes,
            compiled.graphics_writes_depth,
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("translated image sample domain"),
        "{error}"
    );
    let texture = MetalRgba8Texture::upload(
        gpu.device(),
        MetalRgba8TextureDesc::new(1, 1, 1).unwrap(),
        &[Rgba8MipLevel::new_packed(0, 1, 1, &rgba)],
    )
    .unwrap();
    let sampler =
        MetalSampler::new(gpu.device(), xenora_texture::SamplerDesc::nearest_clamp()).unwrap();
    let error = gpu
        .render_rgba8_sampled(
            &compiled.msl,
            ENTRIES,
            &POSITIONS,
            &[[0.0; 4]; 3],
            [4, 4],
            CLEAR,
            Some((&texture, &sampler)),
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("translated image sample domain"),
        "{error}"
    );
}

#[test]
fn translated_depth_array_and_cube_comparison_are_native() {
    use xenora_ref::depth::CompareFunction;
    use xenora_ref::graphics::{
        RefAttachment, RefColorFormat, RefColorTarget, RefGraphicsSampler, RefGraphicsTexture,
        RefGraphicsTextureFormat, RefRasterState, RefTextureDimension, RefTranslatedDraw,
        render_translated_draw,
    };
    use xenora_ref::indexed::RefIndices;

    let vs = include_bytes!("../../../../fixtures/rdna2/x9-constant-vs.bin");
    let ps = include_bytes!("../../../../fixtures/rdna2/x9-shadow-array-cube-ps.bin");
    let compiled = compile_graphics(Architecture::Gfx1030, vs, ps)
        .expect("compile layered depth comparison pair");
    let gpu = context();
    // The fixture compares reference 0.5 against array slice 1 and cube
    // face +X. Those sites produce opposite outcomes under Less; all other
    // slices and faces invert the intended answer.
    let array = [0.25_f32; 4]
        .into_iter()
        .chain([0.75; 4])
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    let cube = [0.25_f32; 4]
        .into_iter()
        .chain([0.75; 20])
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    let comparison = RefGraphicsSampler {
        comparison: Some(CompareFunction::Less),
        ..RefGraphicsSampler::point_clamp()
    };
    let samples = [
        RefGraphicsTexture {
            slot: 0,
            dimension: RefTextureDimension::Array { layers: 2 },
            format: RefGraphicsTextureFormat::D32Float,
            width: 2,
            height: 2,
            mips: 1,
            bytes: &array,
            sampler: comparison,
        },
        RefGraphicsTexture {
            slot: 1,
            dimension: RefTextureDimension::Cube,
            format: RefGraphicsTextureFormat::D32Float,
            width: 2,
            height: 2,
            mips: 1,
            bytes: &cube,
            sampler: comparison,
        },
    ];
    let colors = [RefColorTarget {
        format: RefColorFormat::Rgba8Unorm,
        initial: RefAttachment::Clear(CLEAR),
        blend: None,
        mask: [true; 4],
    }];
    let draw = RefTranslatedDraw {
        vertex_shader: vs,
        pixel_shader: ps,
        extent: [4, 4],
        positions: &POSITIONS,
        attributes: &[[0.; 4]; 3],
        indices: RefIndices::U16(&[0, 1, 2]),
        start_index: 0,
        index_count: 3,
        base_vertex: 0,
        instance_count: 1,
        start_instance_location: 0,
        instances: None,
        texture: None,
        sampled_textures: &samples,
        vertex_sampled_textures: &[],
        raster: RefRasterState::default(),
        vertex_constant_buffers: &[],
        pixel_constant_buffers: &[],
        colors: &colors,
        depth: None,
        stencil: None,
        scissor: None,
        front_counter_clockwise: false,
    };
    let expected = vec![[255, 0, 128, 255]; 16];
    assert_eq!(
        render_translated_draw(&draw)
            .expect("independent depth slice and face comparison")
            .colors[0],
        expected
    );
    let actual = gpu
        .render_translated_draw(
            &compiled.msl,
            ENTRIES,
            &draw,
            compiled.graphics_vertex_constant_buffer_bytes,
            compiled.graphics_fragment_constant_buffer_bytes,
            compiled.graphics_writes_depth,
        )
        .expect("native depth array and cube comparison");
    assert_eq!(actual.colors[0], expected);
}

#[test]
fn translated_all_comparison_functions_exact_center_pcf() {
    use xenora_ref::depth::CompareFunction;
    use xenora_ref::graphics::{
        RefAttachment, RefColorFormat, RefColorTarget, RefGraphicsSampler, RefGraphicsTexture,
        RefGraphicsTextureFormat, RefRasterState, RefTextureDimension, RefTranslatedDraw,
        render_translated_draw,
    };
    use xenora_ref::indexed::RefIndices;

    let vs = include_bytes!("../../../../fixtures/rdna2/x9-varying-vs.bin");
    let ps = include_bytes!("../../../../fixtures/rdna2/x9-shadow-ps.bin");
    let compiled = compile_graphics(Architecture::Gfx1030, vs, ps)
        .expect("compile all comparison sample forms");
    let gpu = context();
    // (0.5, 0.5) samples all four texel centers with equal weight.
    // Reference depth 0.5 has one greater stored depth, one equal and two
    // lower. Resolve each relation before filtering these four binary taps.
    let depth = [0.25_f32, 0.75, 0.5, 0.25]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    let colors = [RefColorTarget {
        format: RefColorFormat::Rgba8Unorm,
        initial: RefAttachment::Clear(CLEAR),
        blend: None,
        mask: [true; 4],
    }];
    for (compare, expected) in [
        (CompareFunction::Never, 0),
        (CompareFunction::Less, 64),
        (CompareFunction::Equal, 64),
        (CompareFunction::LessEqual, 128),
        (CompareFunction::Greater, 128),
        (CompareFunction::NotEqual, 191),
        (CompareFunction::GreaterEqual, 191),
        (CompareFunction::Always, 255),
    ] {
        let samples = [RefGraphicsTexture {
            slot: 0,
            dimension: RefTextureDimension::D2,
            format: RefGraphicsTextureFormat::D32Float,
            width: 2,
            height: 2,
            mips: 1,
            bytes: &depth,
            sampler: RefGraphicsSampler {
                filter: 0x14,
                comparison: Some(compare),
                ..RefGraphicsSampler::point_clamp()
            },
        }];
        let draw = RefTranslatedDraw {
            vertex_shader: vs,
            pixel_shader: ps,
            extent: [4, 4],
            positions: &POSITIONS,
            attributes: &[[0.5, 0.5, 0.5, 1.0]; 3],
            indices: RefIndices::U16(&[0, 1, 2]),
            start_index: 0,
            index_count: 3,
            base_vertex: 0,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            texture: None,
            sampled_textures: &samples,
            vertex_sampled_textures: &[],
            raster: RefRasterState::default(),
            vertex_constant_buffers: &[],
            pixel_constant_buffers: &[],
            colors: &colors,
            depth: None,
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
        };
        let expected = vec![[expected, expected, expected, 255]; 16];
        assert_eq!(
            render_translated_draw(&draw)
                .expect("independent PCF reference")
                .colors[0],
            expected,
            "CPU {compare:?}"
        );
        let actual = gpu
            .render_translated_draw(
                &compiled.msl,
                ENTRIES,
                &draw,
                compiled.graphics_vertex_constant_buffer_bytes,
                compiled.graphics_fragment_constant_buffer_bytes,
                compiled.graphics_writes_depth,
            )
            .expect("native center PCF");
        assert_eq!(actual.colors[0], expected, "Metal {compare:?}");
    }
}
