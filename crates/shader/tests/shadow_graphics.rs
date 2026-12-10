// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_shader::{Architecture::Gfx1030, GraphicsTextureKind::*, compile_graphics};

const VARYING: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-varying-vs.bin");
const HEIGHT: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-shadow-sampled-vs.bin");
const SHADOW: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-shadow-ps.bin");
const MAIN: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-shadow-main-ps.bin");
const DEPTH: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-shadow-depth-ps.bin");
const ARRAY_CUBE: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-array-cube-ps.bin");

#[test]
fn comparison_sample_modes_reflect_depth_and_comparison_sampler() {
    let compiled = compile_graphics(Gfx1030, VARYING, SHADOW).unwrap();
    assert_eq!(
        compiled.graphics_texture_kinds,
        [Some(Depth2d), None, None, None]
    );
    assert_eq!(compiled.graphics_texture_mask, 1);
    assert_eq!(compiled.graphics_sampler_mask, 1);
    assert_eq!(compiled.graphics_comparison_sampler_mask, 1);
    assert_eq!(compiled.graphics_implicit_comparison_texture_mask, 1);
    assert_eq!(compiled.msl.matches(".sample_compare(").count(), 3);
    assert!(compiled.msl.contains("depth2d<float> tex0 [[texture(0)]]"));
    assert!(compiled.graphics_uses_lod_bias);
}

#[test]
fn both_shader_stages_have_distinct_typed_resource_bindings() {
    let compiled = compile_graphics(Gfx1030, HEIGHT, MAIN).unwrap();
    assert_eq!(
        compiled.graphics_vertex_texture_kinds,
        [Some(Color2d), None, None, None]
    );
    assert_eq!(compiled.graphics_vertex_texture_mask, 1);
    assert_eq!(compiled.graphics_vertex_sampler_mask, 1);
    assert_eq!(compiled.graphics_vertex_comparison_sampler_mask, 0);
    assert_eq!(
        compiled.graphics_texture_kinds,
        [
            Some(Depth2d),
            Some(Color2d),
            Some(ColorCube),
            Some(Color2dArray)
        ]
    );
    assert_eq!(compiled.graphics_sampler_mask, 0b1111);
    assert_eq!(compiled.graphics_comparison_sampler_mask, 1);
    assert_eq!(compiled.graphics_color_count, 2);
    assert!(compiled.msl.contains("xenora_lod_bias [[buffer(7)]]"));
    assert!(compiled.msl.contains("xenora_sampling_fault [[buffer(8)]]"));
    assert!(compiled.msl.contains("discard_fragment();"));
    assert!(compiled.msl.contains("tex3.get_array_size()"));
}

#[test]
fn null_export_is_a_depth_only_stage_and_distinct_from_discard() {
    let compiled = compile_graphics(Gfx1030, VARYING, DEPTH).unwrap();
    assert_eq!(compiled.graphics_color_count, 0);
    assert!(!compiled.graphics_writes_depth);
    assert!(compiled.msl.contains("fragment void xenora_pixel("));
    assert!(compiled.msl.contains("discard_fragment();"));
    assert!(!compiled.msl.contains("struct PixelOutput"));
}

#[test]
fn array_and_cube_sample_gather_and_query_use_distinct_view_types() {
    let compiled = compile_graphics(Gfx1030, VARYING, ARRAY_CUBE).unwrap();
    assert_eq!(
        compiled.graphics_texture_kinds,
        [Some(Color2dArray), Some(ColorCube), None, None]
    );
    assert!(
        compiled
            .msl
            .contains("texture2d_array<float, access::sample> tex0")
    );
    assert!(
        compiled
            .msl
            .contains("texturecube<float, access::sample> tex1")
    );
    assert!(compiled.msl.contains("tex0.gather(xenora_gather_sampler0"));
    assert!(compiled.msl.contains("tex1.gather(xenora_gather_sampler1"));
    assert!(compiled.msl.contains("tex0.get_array_size()"));
    assert!(compiled.msl.contains("tex1.get_num_mip_levels()"));
}

#[test]
fn rejects_comparison_and_color_sampling_of_the_same_slot() {
    let mut bytes = MAIN.to_vec();
    // Change the BC7 color sample from synthetic t1/s1 (12/20) to t0/s0 (0/8).
    let word = bytes
        .windows(4)
        .position(|word| word == 0xf09c_0108u32.to_le_bytes())
        .unwrap();
    bytes[word + 6] = 0x40;
    bytes[word + 7] = 0;
    let error = compile_graphics(Gfx1030, HEIGHT, &bytes).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("incompatible texture dimension or comparison sampler")
    );
}

#[test]
fn array_and_cube_comparison_use_depth_view_types() {
    let compiled = compile_graphics(
        Gfx1030,
        include_bytes!("../../../fixtures/rdna2/x9-constant-vs.bin"),
        include_bytes!("../../../fixtures/rdna2/x9-shadow-array-cube-ps.bin"),
    )
    .unwrap();
    assert_eq!(
        compiled.graphics_texture_kinds,
        [Some(Depth2dArray), Some(DepthCube), None, None]
    );
    assert_eq!(compiled.graphics_comparison_sampler_mask, 3);
    assert!(compiled.msl.contains("depth2d_array<float> tex0"));
    assert!(compiled.msl.contains("depthcube<float> tex1"));
    assert!(compiled.msl.contains("tex0.sample_compare(samp0"));
    assert!(compiled.msl.contains("tex1.sample_compare(samp1"));
}
