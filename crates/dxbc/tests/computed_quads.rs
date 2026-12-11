// SPDX-License-Identifier: GPL-3.0-or-later
//! Analytic helper-lane arithmetic and implicit LOD from computed operands.
use xenora_dxbc::{
    decode::Shader,
    interp::{
        AddressMode, AlphaBlend, BlendState, CullMode, Filter, RasterInputs, RasterState,
        SamplerState, Texture, render_bound, render_bound_mrt_sampled,
    },
};

const TRIANGLE: [[f32; 4]; 3] = [
    [-1., 1., 0.25, 1.],
    [1., 1., 0.25, 1.],
    [-1., -1., 0.25, 1.],
];
const VALUES: [[f32; 4]; 3] = [[0.; 4], [0.5, 0., 0., 0.], [0., 0.5, 0., 0.]];
const CLEAR: [u8; 64] = [127; 64];

fn emit(words: &mut Vec<u32>, opcode: u32, operands: &[u32]) {
    words.push(opcode | ((operands.len() as u32 + 1) << 24));
    words.extend(operands);
}

fn decode(mut words: Vec<u32>) -> Shader {
    words[1] = words.len() as u32;
    Shader::decode(
        &words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn vertex() -> Shader {
    let mut words = vec![0x0001_0050, 0];
    emit(&mut words, 95, &[0x0010_10f2, 0]);
    emit(&mut words, 95, &[0x0010_10f2, 1]);
    emit(&mut words, 103, &[0x0010_20f2, 0, 1]);
    emit(&mut words, 101, &[0x0010_20f2, 1]);
    emit(&mut words, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    emit(&mut words, 54, &[0x0010_20f2, 1, 0x0010_1e46, 1]);
    emit(&mut words, 62, &[]);
    decode(words)
}

fn inputs(texture: Option<&Texture>) -> RasterInputs<'_> {
    RasterInputs {
        vertices: &TRIANGLE,
        auxiliary: &VALUES,
        vertex_cbv: &[],
        extent: [4, 4],
        color: &CLEAR,
        depth: None,
        texture,
    }
}

fn state() -> RasterState {
    RasterState {
        viewport: [0., 0., 4., 4., 0., 1.],
        scissor: None,
        cull: CullMode::None,
        front_counter_clockwise: false,
        depth_compare: None,
        depth_write: false,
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

#[test]
fn nonlinear_temporary_distinguishes_coarse_and_fine_pairs() {
    let mut pixel = vec![0x0000_0050, 0];
    emit(&mut pixel, 98 | (4 << 11), &[0x0010_10f2, 0]);
    emit(&mut pixel, 101, &[0x0010_20f2, 0]);
    emit(&mut pixel, 104, &[1]);
    // r0.x = v0.x * v0.y
    emit(
        &mut pixel,
        56,
        &[0x0010_0012, 0, 0x0010_1006, 0, 0x0010_1016, 0],
    );
    for (opcode, mask) in [(122, 1), (124, 2), (123, 4), (125, 8)] {
        emit(
            &mut pixel,
            opcode,
            &[0x0010_2002 | (mask << 4), 0, 0x0010_0006, 0],
        );
    }
    emit(&mut pixel, 62, &[]);
    let result = render_bound(&vertex(), &decode(pixel), &inputs(None), &state()).unwrap();
    let mut expected = CLEAR.to_vec();
    // The interpolated factors are (x + 0.5)/8 and (y + 0.5)/8.
    // For their product, dx depends only on y and dy only on x.
    for y in 0..4 {
        for x in 0..4 {
            if x + y > 2 {
                continue;
            }
            let channels = [y & !1, x & !1, y, x]
                .map(|axis| ((((axis as f32 + 0.5) / 64.) * 255.) + 0.5).floor() as u8);
            expected[(y * 4 + x) * 4..(y * 4 + x + 1) * 4].copy_from_slice(&channels);
        }
    }
    assert_eq!(result.color, expected);
}

#[test]
fn scaled_temporary_selects_mip_for_implicit_and_biased_sampling() {
    let base = Texture {
        width: 4,
        height: 4,
        rgba8: [255, 0, 0, 255].repeat(16),
    };
    let mips = [
        Texture {
            width: 2,
            height: 2,
            rgba8: [0, 255, 0, 255].repeat(4),
        },
        Texture {
            width: 1,
            height: 1,
            rgba8: vec![0, 0, 255, 255],
        },
    ];
    for opcode in [69, 74] {
        let mut pixel = vec![0x0000_0050, 0];
        emit(&mut pixel, 88 | (3 << 11), &[0x0010_70f2, 0, 0x5555]);
        emit(&mut pixel, 90, &[0x0010_6000, 0]);
        emit(&mut pixel, 98 | (4 << 11), &[0x0010_10f2, 0]);
        emit(&mut pixel, 101, &[0x0010_20f2, 0]);
        emit(&mut pixel, 104, &[1]);
        // r0 = v0 * scale. The derivative is scale/8.
        let scale: f32 = if opcode == 69 { 4. } else { 2. };
        emit(
            &mut pixel,
            56,
            &[0x0010_00f2, 0, 0x0010_1e46, 0, 0x0000_4001, scale.to_bits()],
        );
        let mut operands = vec![
            0x0010_20f2,
            0,
            0x0010_0e46,
            0,
            0x0010_7e46,
            0,
            0x0010_6000,
            0,
        ];
        if opcode == 74 {
            operands.extend([0x0000_4001, 1f32.to_bits()]);
        }
        emit(&mut pixel, opcode, &operands);
        emit(&mut pixel, 62, &[]);
        let result = render_bound_mrt_sampled(
            &vertex(),
            &decode(pixel),
            &inputs(Some(&base)),
            &state(),
            &[],
            &[],
            None,
            &mips,
            Filter::Point,
        )
        .unwrap();
        // rho = 4 * (4/8) = 2, or rho=1 plus one bias: mip 1.
        let mut expected = CLEAR.to_vec();
        for y in 0..4 {
            for x in 0..4 {
                if x + y <= 2 {
                    expected[(y * 4 + x) * 4..(y * 4 + x + 1) * 4]
                        .copy_from_slice(&[0, 255, 0, 255]);
                }
            }
        }
        assert_eq!(result.colors[0], expected, "opcode {opcode}");
    }
}

fn single_mip_shader(derivative: Option<bool>) -> Shader {
    let mut pixel = vec![0x0000_0050, 0];
    emit(&mut pixel, 88 | (3 << 11), &[0x0010_70f2, 0, 0x5555]);
    emit(&mut pixel, 89, &[0x0020_80f2, 0, 1]);
    emit(&mut pixel, 90, &[0x0010_6000, 0]);
    emit(&mut pixel, 98 | (4 << 11), &[0x0010_10f2, 0]);
    emit(&mut pixel, 101, &[0x0010_20f2, 0]);
    emit(&mut pixel, 104, &[2]);
    if derivative == Some(true) {
        // An actual computed derivative early in the prefix still needs
        // four invocations; later, unrelated base-level sampling does not.
        emit(&mut pixel, 54, &[0x0010_0012, 1, 0x0010_1006, 0]);
        emit(&mut pixel, 122, &[0x0010_0012, 1, 0x0010_0006, 1]);
    }
    // v0.x = (x+.5)/8, so the integer CB index is 0 in the covered
    // lane and 1 in uncovered lanes to its right. Only one vector exists.
    emit(
        &mut pixel,
        56,
        &[0x0010_0012, 0, 0x0010_1006, 0, 0x0000_4001, 8f32.to_bits()],
    );
    emit(&mut pixel, 28, &[0x0010_0012, 0, 0x0010_0006, 0]);
    // mov r0.xy, cb0[0 + r0.x]
    emit(
        &mut pixel,
        54,
        &[0x0010_0032, 0, 0x0620_8e46, 0, 0, 0x0010_0006, 0],
    );
    if derivative == Some(false) {
        // The direct interpolation path does not execute the earlier
        // CB loads in uncovered lanes even though it needs gradients.
        emit(&mut pixel, 122, &[0x0010_0012, 1, 0x0010_1006, 0]);
    }
    emit(
        &mut pixel,
        69,
        &[
            0x0010_20f2,
            0,
            0x0010_0e46,
            0,
            0x0010_7e46,
            0,
            0x0010_6000,
            0,
        ],
    );
    if derivative.is_some() {
        // Observe the computed/direct derivative, not just its execution.
        emit(&mut pixel, 54, &[0x0010_2082, 0, 0x0010_0006, 1]);
    }
    emit(&mut pixel, 62, &[]);
    decode(pixel)
}

#[test]
fn single_mip_sampling_does_not_execute_unneeded_helper_reads() {
    use xenora_dxbc::interp::{
        GraphicsSampler, GraphicsSampling, GraphicsTexture, SamplerLod, render_bound_mrt_slots,
    };
    let base = Texture {
        width: 2,
        height: 2,
        rgba8: [255, 0, 0, 255].repeat(4),
    };
    let mip = Texture {
        width: 1,
        height: 1,
        rgba8: vec![0, 255, 0, 255],
    };
    let mut state = state();
    state.scissor = Some([0, 0, 1, 1]);
    let coordinates = [0.25f32, 0.25, 0.0, 0.0].map(f32::to_bits);
    for derivative in [None, Some(false), Some(true)] {
        let pixel = single_mip_shader(derivative);
        let draw = |mip_levels: &[Texture]| {
            let mut sampling = GraphicsSampling::default();
            sampling.textures[0] = Some(GraphicsTexture::Rgba8 {
                base: &base,
                mip_levels,
            });
            sampling.samplers[0] = Some(GraphicsSampler {
                state: state.sampler,
                mip_filter: Filter::Point,
                compare: None,
                address_w: AddressMode::Clamp,
                lod: SamplerLod::default(),
            });
            sampling.pixel_constants[0] = &coordinates;
            render_bound_mrt_slots(
                &vertex(),
                &pixel,
                &inputs(None),
                &state,
                &[],
                &[],
                None,
                &sampling,
                None,
                None,
            )
        };
        let result = draw(&[]).unwrap();
        let mut expected = CLEAR.to_vec();
        expected[..4].copy_from_slice(&[255, 0, 0, if derivative.is_some() { 32 } else { 255 }]);
        assert_eq!(result.colors[0], expected, "derivative case {derivative:?}");
        assert!(draw(std::slice::from_ref(&mip)).is_err());
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_single_mip_sampling_does_not_execute_unneeded_helper_reads() {
    use xenora_dxbc::msl::graphics_msl_bound;
    use xenora_metal::{ColorWriteMask, DxbcCullMode, NativeCompute, dxbc as metal};
    use xenora_texture::{AddressMode as MetalAddress, FilterMode, SamplerDesc};

    let gpu = NativeCompute::new().expect("native Metal device");
    let base = [255, 0, 0, 255].repeat(4);
    let levels = [base.as_slice()];
    let coordinates = [0.25f32, 0.25, 0.0, 0.0].map(f32::to_bits);
    let mut texture_slots = [None; 8];
    texture_slots[0] = Some(metal::GraphicsTextureInput::Rgba8(metal::TextureMipInput {
        width: 2,
        height: 2,
        levels: &levels,
    }));
    let mut sampler = SamplerDesc::nearest_clamp();
    sampler.mip_filter = FilterMode::Nearest;
    let mut sampler_slots = [None; 8];
    sampler_slots[0] = Some(metal::GraphicsSamplerInput {
        desc: sampler,
        comparison: None,
        address_w: MetalAddress::ClampToEdge,
    });
    let mut constants = [&[][..]; 8];
    constants[0] = &coordinates;
    let sampling = metal::GraphicsSamplingInput {
        extra_vertex_registers: &[],
        textures: texture_slots,
        samplers: sampler_slots,
        vertex_constants: [&[]; 8],
        pixel_constants: constants,
    };
    let colors = [metal::ColorInput {
        rgba8: &CLEAR,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    for derivative in [None, Some(false), Some(true)] {
        let source = graphics_msl_bound(&vertex(), &single_mip_shader(derivative)).unwrap();
        let actual = metal::render_pass_bound_extended(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &TRIANGLE,
                auxiliary: &VALUES,
                vertex_cbv: &[],
                extent: [4, 4],
                colors: &colors,
                depth: None,
                texture: None,
            },
            metal::RasterPassState {
                viewport: [0., 0., 4., 4., 0., 1.],
                scissor: Some([0, 0, 1, 1]),
                cull: DxbcCullMode::None,
                front_counter_clockwise: false,
                depth_compare: None,
                depth_write: false,
                stencil: None,
                sampler,
                writes_depth: false,
                depth_bias: None,
                count_visibility: false,
            },
            metal::RasterPassOptions {
                graphics_sampling: Some(&sampling),
                ..Default::default()
            },
        )
        .unwrap();
        let mut expected = CLEAR.to_vec();
        expected[..4].copy_from_slice(&[255, 0, 0, if derivative.is_some() { 32 } else { 255 }]);
        assert_eq!(actual.colors[0], expected, "derivative case {derivative:?}");
    }
}
