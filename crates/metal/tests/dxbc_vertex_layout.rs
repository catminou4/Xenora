// SPDX-License-Identifier: GPL-3.0-or-later

#![cfg(feature = "gpu-tests")]

use xenora_metal::{ColorWriteMask, DxbcCullMode, NativeCompute, dxbc};
use xenora_texture::SamplerDesc;

const SOURCE: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct Input {
    uint4 position [[attribute(0)]];
    uint4 translation [[attribute(1)]];
    uint4 r2 [[attribute(2)]];
    uint4 r3 [[attribute(3)]];
    uint4 r4 [[attribute(4)]];
    uint4 r5 [[attribute(5)]];
    uint4 r6 [[attribute(6)]];
    uint4 flag [[attribute(7)]];
};
struct Output {
    float4 position [[position]];
    float4 color [[flat]];
};
vertex Output dxbc_vertex(Input in [[stage_in]]) {
    float4 position = as_type<float4>(in.position);
    position.x = position.x * 0.5f + as_type<float>(in.translation.x);
    float4 color = in.flag.x == 0xffffffffu ? float4(0, 1, 0, 1) : float4(1, 0, 0, 1);
    return Output{position, color};
}
fragment float4 dxbc_fragment(Output in [[stage_in]]) {
    return in.color;
}
"#;

fn render(mixed: bool) -> Result<dxbc::RasterPassOutput, xenora_metal::MetalError> {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let quad = [
        [-1.0, -1.0, 0.0, 1.0],
        [1.0, -1.0, 0.0, 1.0],
        [-1.0, 1.0, 0.0, 1.0],
        [-1.0, 1.0, 0.0, 1.0],
        [1.0, -1.0, 0.0, 1.0],
        [1.0, 1.0, 0.0, 1.0],
    ];
    let positions = quad.repeat(2);
    let mut translation = [[-0.5, 0.0, 0.0, 0.0]; 12];
    translation[6..].fill([0.5, 0.0, 0.0, 0.0]);
    if mixed {
        translation[7][0] = 0.75;
    }
    let mut extra = [[[0.0; 4]; 6]; 12];
    for row in &mut extra[6..] {
        row[5][0] = f32::from_bits(u32::MAX);
    }
    dxbc::render_pass_bound_slots(
        &gpu,
        SOURCE,
        dxbc::RasterPassInputs {
            instance_count: 2,
            vertices: &positions,
            auxiliary: &translation,
            vertex_cbv: &[],
            extent: [4, 4],
            colors: &[dxbc::ColorInput {
                rgba8: &[0; 64],
                blend: None,
                write_mask: ColorWriteMask::ALL,
            }],
            depth: None,
            texture: None,
        },
        dxbc::RasterPassState {
            viewport: [0.0, 0.0, 4.0, 4.0, 0.0, 1.0],
            scissor: None,
            cull: DxbcCullMode::None,
            front_counter_clockwise: false,
            depth_compare: None,
            depth_write: false,
            stencil: None,
            sampler: SamplerDesc::default(),
            writes_depth: false,
            count_visibility: false,
            depth_bias: None,
        },
        &dxbc::GraphicsSamplingInput {
            extra_vertex_registers: &extra,
            textures: [None; 8],
            samplers: [None; 8],
            vertex_constants: [&[]; 8],
            pixel_constants: [&[]; 8],
        },
        None,
    )
}

#[test]
fn native_per_vertex_and_per_instance_attributes_preserve_integer_words() {
    let output = render(false).expect("native descriptor render");
    let expected_row = [
        255, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
    ];
    assert_eq!(output.colors, vec![expected_row.repeat(4)]);
}

#[test]
fn native_descriptor_rejects_unfactorable_register() {
    let error = render(true).expect_err("mixed-rate register is outside the descriptor layout");
    assert!(
        error.to_string().contains("mixed-rate register stream"),
        "{error}"
    );
}
