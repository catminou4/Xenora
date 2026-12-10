// SPDX-License-Identifier: GPL-3.0-or-later
//! Aliased single-sample wireframe coverage (D3D11.3 §§3.4.3, 15.13).

use xenora_dxbc::{
    container::Container,
    decode::Shader,
    interp::{
        AddressMode, AlphaBlend, BlendState, Compare, CullMode, DepthAttachment, DepthFormat,
        Filter, RasterInputs, RasterPassOptions, RasterState, SamplerState, render_bound_extended,
    },
};

const EXTENT: [usize; 2] = [8, 8];
// Pixel-center endpoints (1.5,1.5), (6.5,1.5), (1.5,6.5).
const TRIANGLE: [[f32; 4]; 3] = [
    [-0.625, 0.625, 0.25, 1.0],
    [0.625, 0.625, 0.25, 1.0],
    [-0.625, -0.625, 0.25, 1.0],
];
const AUX: [[f32; 4]; 3] = [[0.; 4]; 3];
const INITIAL: [u8; 256] = [0; 256];
const DEPTH: [u32; 64] = [1.0f32.to_bits(); 64];
const CONSTANTS: [u32; 8] = [0, 0, 0, 0, 1.0f32.to_bits(), 0, 0, 1.0f32.to_bits()];

fn shaders() -> (Shader, Shader) {
    let vertex = Container::parse(include_bytes!("../../../fixtures/dxbc/vertex.dxbc"))
        .unwrap()
        .shader()
        .unwrap();
    let words = [
        0x50u32,
        14, // ps_5_0
        0x0300_1062,
        0x0010_10f2,
        0, // dcl_input_ps linear v0
        0x0300_0065,
        0x0010_20f2,
        0, // dcl_output o0
        0x0500_0036,
        0x0010_20f2,
        0,
        0x0010_1e46,
        0,           // mov o0, v0
        0x0100_003e, // ret
    ];
    let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    (vertex, Shader::decode(&bytes).unwrap())
}

fn state() -> RasterState {
    RasterState {
        viewport: [0., 0., 8., 8., 0., 1.],
        scissor: None,
        cull: CullMode::None,
        front_counter_clockwise: false,
        depth_compare: Some(Compare::Less),
        depth_write: true,
        blend: BlendState {
            enabled: false,
            write_mask: 15,
            alpha: AlphaBlend::OneZero,
        },
        sampler: SamplerState {
            filter: Filter::Point,
            address_u: AddressMode::Clamp,
            address_v: AddressMode::Clamp,
        },
    }
}

fn render_wireframe(
    vs: &Shader,
    ps: &Shader,
    input: &RasterInputs<'_>,
    state: &RasterState,
) -> Result<xenora_dxbc::interp::RasterResult, xenora_dxbc::DxbcError> {
    let mut result = render_bound_extended(
        vs,
        ps,
        input,
        state,
        RasterPassOptions {
            wireframe: true,
            ..Default::default()
        },
    )?;
    Ok(xenora_dxbc::interp::RasterResult {
        color: result.colors.remove(0),
        depth: result.depth,
    })
}

fn input(vertices: &[[f32; 4]; 3]) -> RasterInputs<'_> {
    RasterInputs {
        vertices,
        auxiliary: &AUX,
        vertex_cbv: &CONSTANTS,
        extent: EXTENT,
        color: &INITIAL,
        depth: Some(DepthAttachment {
            format: DepthFormat::D32Float,
            words: &DEPTH,
        }),
        texture: None,
    }
}

// The three pixel-center lines leave the diamond of every traversed pixel
// except each directed endpoint. The next line covers that endpoint, so the
// triangle perimeter is exactly 15 distinct pixels, with no interior pixels.
fn expected() -> (Vec<u8>, Vec<u32>) {
    let mut colors = INITIAL.to_vec();
    let mut depth = DEPTH.to_vec();
    for y in 1..=6 {
        for x in 1..=6 {
            if x == 1 || y == 1 || x + y == 7 {
                let index = y * 8 + x;
                colors[index * 4..index * 4 + 4].copy_from_slice(&[255, 0, 0, 255]);
                depth[index] = 0.25f32.to_bits();
            }
        }
    }
    (colors, depth)
}

#[test]
fn wireframe_analytic_perimeter_and_depth() {
    let (vs, ps) = shaders();
    let result = render_wireframe(&vs, &ps, &input(&TRIANGLE), &state()).unwrap();
    let (colors, depth) = expected();
    assert_eq!(result.color, colors);
    assert_eq!(result.depth, Some(depth));
}

#[test]
fn wireframe_refuses_clipping_and_degenerate_triangle() {
    let (vs, ps) = shaders();
    let mut vertices = TRIANGLE;
    vertices[0][0] = -1.5;
    let error = render_wireframe(&vs, &ps, &input(&vertices), &state()).unwrap_err();
    assert!(error.to_string().contains("wireframe clipping"), "{error}");
    vertices = TRIANGLE;
    vertices[2] = TRIANGLE[1];
    let error = render_wireframe(&vs, &ps, &input(&vertices), &state()).unwrap_err();
    assert!(
        error.to_string().contains("degenerate wireframe"),
        "{error}"
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_wireframe_analytic_perimeter_and_depth() {
    use xenora_dxbc::msl::graphics_msl_bound;
    use xenora_metal::{ColorWriteMask, DepthCompare, DxbcCullMode, NativeCompute, dxbc as metal};
    use xenora_texture::SamplerDesc;

    let (vs, ps) = shaders();
    let gpu = NativeCompute::new().expect("native Metal device");
    let cpu = render_wireframe(&vs, &ps, &input(&TRIANGLE), &state()).unwrap();
    let result = metal::render_pass_bound_extended(
        &gpu,
        &graphics_msl_bound(&vs, &ps).unwrap(),
        metal::RasterPassInputs {
            instance_count: 1,
            vertices: &TRIANGLE,
            auxiliary: &AUX,
            vertex_cbv: &CONSTANTS,
            extent: EXTENT,
            colors: &[metal::ColorInput {
                rgba8: &INITIAL,
                blend: None,
                write_mask: ColorWriteMask::ALL,
            }],
            depth: Some(metal::DepthInput {
                format: metal::DepthFormat::D32Float,
                words: &DEPTH,
            }),
            texture: None,
        },
        metal::RasterPassState {
            viewport: state().viewport,
            scissor: None,
            cull: DxbcCullMode::None,
            front_counter_clockwise: false,
            depth_compare: Some(DepthCompare::Less),
            depth_write: true,
            stencil: None,
            sampler: SamplerDesc::nearest_clamp(),
            writes_depth: false,
            count_visibility: false,
            depth_bias: None,
        },
        metal::RasterPassOptions {
            wireframe: true,
            ..Default::default()
        },
    )
    .unwrap();
    let (colors, depth) = expected();
    assert_eq!(result.colors, vec![colors]);
    assert_eq!(result.depth, Some(depth));
    assert_eq!(result.colors, vec![cpu.color]);
    assert_eq!(result.depth, cpu.depth);
}
