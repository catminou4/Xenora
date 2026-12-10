// SPDX-License-Identifier: GPL-3.0-or-later
//! Lane-local sample_l, sample_d, sample_c_lz and resinfo across stages.
use xenora_dxbc::{
    decode::Shader,
    interp::{
        AddressMode, AlphaBlend, BlendState, Compare, CullMode, DepthSampleTexture, Filter,
        GraphicsSampler, GraphicsStageSampling, GraphicsTexture, RasterInputs, RasterPassOptions,
        RasterState, SamplerLod, SamplerState, Texture, execute_compute_slots,
        execute_compute_slots_sampled, render_bound_extended_stages,
    },
};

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

fn declarations(words: &mut Vec<u32>) {
    for slot in [1, 2] {
        emit(words, 88 | (3 << 11), &[0x0010_70f2, slot, 0x5555]);
    }
    emit(words, 90, &[0x0010_6000, 3]);
    emit(words, 90 | (1 << 11), &[0x0010_6000, 4]);
    emit(words, 104, &[6]);
}

fn samples(words: &mut Vec<u32>) {
    // The SM5 instruction operand budget permits only one immediate source.
    // Keep the common coordinate and the first explicit gradient in temps.
    emit(
        words,
        54,
        &[
            0x0010_00f2,
            4,
            0x0000_40f2,
            0.25f32.to_bits(),
            0.25f32.to_bits(),
            0,
            0,
        ],
    );
    emit(
        words,
        54,
        &[0x0010_00f2, 5, 0x0000_40f2, 0.5f32.to_bits(), 0, 0, 0],
    );
    let uv = [0x0010_0e46, 4];
    let mut instruction = vec![0x0010_00f2, 0];
    instruction.extend(uv);
    instruction.extend([0x0010_7e46, 1, 0x0010_6000, 3, 0x0000_4001, 1f32.to_bits()]);
    emit(words, 72, &instruction);
    let mut instruction = vec![0x0010_00f2, 1];
    instruction.extend(uv);
    instruction.extend([0x0010_7e46, 1, 0x0010_6000, 3]);
    instruction.extend([0x0010_0e46, 5]);
    instruction.extend([0x0000_40f2, 0, 0.5f32.to_bits(), 0, 0]);
    emit(words, 73, &instruction);
    let mut instruction = vec![0x0010_00f2, 2];
    instruction.extend(uv);
    instruction.extend([
        0x0010_7006,
        2,
        0x0010_6000,
        4,
        0x0000_4001,
        0.5f32.to_bits(),
    ]);
    emit(words, 71, &instruction);
    emit(
        words,
        61 | 0x1000,
        &[0x0010_00f2, 3, 0x0000_4001, 1, 0x0010_7e46, 1],
    );
}

fn sampler_state() -> SamplerState {
    SamplerState {
        filter: Filter::Point,
        address_u: AddressMode::Clamp,
        address_v: AddressMode::Clamp,
    }
}

fn sampling<'a>(
    base: &'a Texture,
    mip: &'a [Texture],
    depth: &'a [u32],
) -> GraphicsStageSampling<'a> {
    let mut sampling = GraphicsStageSampling::default();
    sampling.textures[1] = Some(GraphicsTexture::Rgba8 {
        base,
        mip_levels: mip,
    });
    sampling.textures[2] = Some(GraphicsTexture::Depth32(DepthSampleTexture {
        width: 1,
        height: 1,
        words: depth,
    }));
    let sampler = GraphicsSampler {
        state: sampler_state(),
        mip_filter: Filter::Point,
        compare: None,
        address_w: AddressMode::Clamp,
        lod: SamplerLod::default(),
    };
    sampling.samplers[3] = Some(sampler);
    sampling.samplers[4] = Some(GraphicsSampler {
        compare: Some(Compare::Less),
        ..sampler
    });
    sampling
}

fn base_texture() -> Texture {
    Texture {
        width: 4,
        height: 4,
        rgba8: [255, 0, 0, 255].repeat(16),
    }
}

fn mip_texture() -> Texture {
    Texture {
        width: 2,
        height: 2,
        rgba8: [0, 255, 0, 255].repeat(4),
    }
}

fn compute() -> Shader {
    let mut words = vec![0x0005_0050, 0];
    declarations(&mut words);
    emit(&mut words, 158, &[0x0011_e0f2, 0, 64]);
    emit(&mut words, 155, &[1, 1, 1]);
    samples(&mut words);
    // The coordinate temporary is no longer needed; use its first component
    // to select record zero, leaving the byte offset as the sole immediate.
    emit(&mut words, 54, &[0x0010_0012, 4, 0x0000_4001, 0]);
    for (register, offset) in [(0, 0), (1, 16), (2, 32), (3, 48)] {
        emit(
            &mut words,
            168,
            &[
                0x0011_e0f2,
                0,
                0x0010_000a,
                4,
                0x0000_4001,
                offset,
                0x0010_0e46,
                register,
            ],
        );
    }
    emit(&mut words, 62, &[]);
    decode(words)
}

#[test]
fn compute_explicit_texture_sampling_and_queries() {
    let base = base_texture();
    let mips = [mip_texture()];
    let depth = [0.75f32.to_bits()];
    let sampling = sampling(&base, &mips, &depth);
    let shader = compute();
    let mut uavs = [&[][..]; 8];
    uavs[0] = &[17; 16];
    let result =
        execute_compute_slots_sampled(&shader, [&[]; 8], [&[]; 8], uavs, [1, 1, 1], &sampling)
            .unwrap();
    let green = [0f32, 1., 0., 1.].map(f32::to_bits);
    let mut expected = green.repeat(2);
    expected.extend([1f32.to_bits(); 4]);
    expected.extend([2, 2, 0, 2]);
    assert_eq!(result[0], expected);
    assert!(execute_compute_slots(&shader, [&[]; 8], [&[]; 8], uavs, [1, 1, 1]).is_err());
    let mut invalid = sampling;
    invalid.samplers[4] = invalid.samplers[3];
    assert!(
        execute_compute_slots_sampled(&shader, [&[]; 8], [&[]; 8], uavs, [1, 1, 1], &invalid)
            .is_err()
    );
}

fn vertex() -> Shader {
    let mut words = vec![0x0001_0050, 0];
    declarations(&mut words);
    emit(&mut words, 95, &[0x0010_10f2, 0]);
    emit(&mut words, 103, &[0x0010_20f2, 0, 1]);
    emit(&mut words, 101, &[0x0010_20f2, 1]);
    emit(&mut words, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    samples(&mut words);
    emit(
        &mut words,
        0,
        &[0x0010_00f2, 0, 0x0010_0e46, 0, 0x0010_0e46, 1],
    );
    emit(
        &mut words,
        56,
        &[
            0x0010_00f2,
            0,
            0x0010_0e46,
            0,
            0x0000_4001,
            0.25f32.to_bits(),
        ],
    );
    emit(
        &mut words,
        56,
        &[
            0x0010_00f2,
            2,
            0x0010_0e46,
            2,
            0x0000_4001,
            0.25f32.to_bits(),
        ],
    );
    emit(
        &mut words,
        0,
        &[0x0010_00f2, 0, 0x0010_0e46, 0, 0x0010_0e46, 2],
    );
    emit(&mut words, 86, &[0x0010_00f2, 3, 0x0010_000a, 3]);
    emit(
        &mut words,
        56,
        &[
            0x0010_00f2,
            3,
            0x0010_0e46,
            3,
            0x0000_4001,
            0.125f32.to_bits(),
        ],
    );
    emit(
        &mut words,
        0,
        &[0x0010_20f2, 1, 0x0010_0e46, 0, 0x0010_0e46, 3],
    );
    emit(&mut words, 62, &[]);
    decode(words)
}

fn pixel() -> Shader {
    let mut words = vec![0x0000_0050, 0];
    emit(&mut words, 98 | (4 << 11), &[0x0010_10f2, 0]);
    emit(&mut words, 101, &[0x0010_20f2, 0]);
    emit(&mut words, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    emit(&mut words, 62, &[]);
    decode(words)
}

#[test]
fn vertex_explicit_texture_sampling_and_queries() {
    let base = base_texture();
    let mips = [mip_texture()];
    let depth = [0.75f32.to_bits()];
    let sampling = sampling(&base, &mips, &depth);
    let positions = [
        [-1., 1., 0.25, 1.],
        [3., 1., 0.25, 1.],
        [-1., -3., 0.25, 1.],
    ];
    let inputs = RasterInputs {
        vertices: &positions,
        auxiliary: &[[0.; 4]; 3],
        vertex_cbv: &[],
        extent: [2, 2],
        color: &[127; 16],
        depth: None,
        texture: None,
    };
    let state = RasterState {
        viewport: [0., 0., 2., 2., 0., 1.],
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
        sampler: sampler_state(),
    };
    let result = render_bound_extended_stages(
        &vertex(),
        &pixel(),
        &inputs,
        &state,
        RasterPassOptions::default(),
        Some(&sampling),
    )
    .unwrap();
    assert_eq!(result.colors[0], [128, 255, 128, 255].repeat(4));
}

#[cfg(feature = "gpu-tests")]
fn native_sampling<'a>(
    levels: &'a [&'a [u8]],
    depth: &'a [u32],
) -> xenora_metal::dxbc::GraphicsStageSamplingInput<'a> {
    use xenora_metal::{DepthCompare, dxbc as metal};
    use xenora_texture::{AddressMode as MetalAddress, FilterMode, SamplerDesc};
    let mut sampling = metal::GraphicsStageSamplingInput::default();
    sampling.textures[1] = Some(metal::GraphicsTextureInput::Rgba8(metal::TextureMipInput {
        width: 4,
        height: 4,
        levels,
    }));
    sampling.textures[2] = Some(metal::GraphicsTextureInput::Depth32(
        metal::DepthSampleInput {
            width: 1,
            height: 1,
            words: depth,
        },
    ));
    let mut desc = SamplerDesc::nearest_clamp();
    desc.mip_filter = FilterMode::Nearest;
    let sampler = metal::GraphicsSamplerInput {
        desc,
        comparison: None,
        address_w: MetalAddress::ClampToEdge,
    };
    sampling.samplers[3] = Some(sampler);
    sampling.samplers[4] = Some(metal::GraphicsSamplerInput {
        comparison: Some(DepthCompare::Less),
        ..sampler
    });
    sampling
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_compute_explicit_texture_sampling_and_queries() {
    use xenora_dxbc::msl::{compute_msl_slots, compute_msl_slots_sampled};
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    let base = base_texture();
    let mips = [mip_texture()];
    let levels = [base.rgba8.as_slice(), mips[0].rgba8.as_slice()];
    let depth = [0.75f32.to_bits()];
    let native = native_sampling(&levels, &depth);
    let shader = compute();
    let mut uavs = [&[][..]; 8];
    uavs[0] = &[17; 16];
    let extents = uavs.map(<[u32]>::len);
    assert!(compute_msl_slots(&shader, [0; 8], [0; 8], extents, [1, 1, 1]).is_err());
    for (bias, color) in [(0., [0f32, 1., 0., 1.]), (-1., [1f32, 0., 0., 1.])] {
        let mut controls = [SamplerLod::default(); 8];
        controls[3].bias = bias;
        let mut cpu_sampling = sampling(&base, &mips, &depth);
        cpu_sampling.samplers[3].as_mut().unwrap().lod = controls[3];
        let cpu = execute_compute_slots_sampled(
            &shader,
            [&[]; 8],
            [&[]; 8],
            uavs,
            [1, 1, 1],
            &cpu_sampling,
        )
        .unwrap();
        let source =
            compute_msl_slots_sampled(&shader, [0; 8], [0; 8], extents, [1, 1, 1], &controls)
                .unwrap();
        let result = gpu
            .run_dxbc_compute_slots_sampled(
                &source,
                [&[]; 8],
                [&[]; 8],
                uavs,
                [1, 1, 1],
                [1, 1, 1],
                &native,
            )
            .unwrap();
        let mut expected = color.map(f32::to_bits).repeat(2);
        expected.extend([1f32.to_bits(); 4]);
        expected.extend([2, 2, 0, 2]);
        assert_eq!(result[0], expected, "bias {bias}");
        assert_eq!(result, cpu);
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_vertex_explicit_texture_sampling_and_queries() {
    use xenora_dxbc::msl::graphics_msl_bound_with_stage_sampler_lod;
    use xenora_metal::{ColorWriteMask, DxbcCullMode, NativeCompute, dxbc as metal};
    use xenora_texture::SamplerDesc;
    let gpu = NativeCompute::new().expect("native Metal device");
    let base = base_texture();
    let mips = [mip_texture()];
    let levels = [base.rgba8.as_slice(), mips[0].rgba8.as_slice()];
    let depth = [0.75f32.to_bits()];
    let native = native_sampling(&levels, &depth);
    let positions = [
        [-1., 1., 0.25, 1.],
        [3., 1., 0.25, 1.],
        [-1., -3., 0.25, 1.],
    ];
    let clear = [127; 16];
    let colors = [metal::ColorInput {
        rgba8: &clear,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    for (bias, expected) in [(0., [128, 255, 128, 255]), (-1., [255, 128, 128, 255])] {
        let mut controls = [SamplerLod::default(); 8];
        controls[3].bias = bias;
        let source = graphics_msl_bound_with_stage_sampler_lod(
            &vertex(),
            &pixel(),
            None,
            &controls,
            &[SamplerLod::default(); 8],
            false,
        )
        .unwrap();
        let result = metal::render_pass_bound_extended_stages(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &positions,
                auxiliary: &[[0.; 4]; 3],
                vertex_cbv: &[],
                extent: [2, 2],
                colors: &colors,
                depth: None,
                texture: None,
            },
            metal::RasterPassState {
                viewport: [0., 0., 2., 2., 0., 1.],
                scissor: None,
                cull: DxbcCullMode::None,
                front_counter_clockwise: false,
                depth_compare: None,
                depth_write: false,
                stencil: None,
                sampler: SamplerDesc::nearest_clamp(),
                writes_depth: false,
                depth_bias: None,
                count_visibility: false,
            },
            metal::RasterPassOptions::default(),
            Some(&native),
        )
        .unwrap();
        assert_eq!(result.colors[0], expected.repeat(4), "bias {bias}");
    }
}
