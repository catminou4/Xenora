// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed Buffer SRVs use canonical four-DWORD elements and resource swizzles.
use xenora_dxbc::{
    decode::Shader,
    interp::{
        AddressMode, AlphaBlend, BlendState, CullMode, Filter, GraphicsBufferBindings,
        RasterInputs, RasterPassOptions, RasterState, SamplerState, execute_compute_slots,
        render_bound_extended_resources,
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

fn compute() -> Shader {
    let mut words = vec![0x0005_0050, 0];
    emit(&mut words, 88 | (1 << 11), &[0x0010_70f2, 2, 0x4444]);
    emit(&mut words, 158, &[0x0011_e0f2, 3, 20]);
    emit(&mut words, 95, &[0x0002_0072]);
    emit(&mut words, 155, &[1, 1, 1]);
    emit(&mut words, 104, &[2]);
    // ld r0, vThreadID.x, t2.wzyx. One element contains four canonical words.
    emit(
        &mut words,
        45,
        &[0x0010_00f2, 0, 0x0002_000a, 0x0010_71b6, 2],
    );
    emit(&mut words, 121, &[0x0010_0012, 1, 0x0010_70f2, 2]);
    emit(
        &mut words,
        168,
        &[0x0011_e0f2, 3, 0x0002_000a, 0x0000_4001, 0, 0x0010_0e46, 0],
    );
    emit(
        &mut words,
        168,
        &[0x0011_e012, 3, 0x0002_000a, 0x0000_4001, 16, 0x0010_0006, 1],
    );
    emit(&mut words, 62, &[]);
    decode(words)
}

#[test]
fn compute_typed_load_swizzle_and_element_count() {
    let shader = compute();
    let source = [10, 20, 30, 40, 50, 60, 70, 80];
    let initial = [99; 10];
    let mut srvs = [&[][..]; 8];
    let mut uavs = [&[][..]; 8];
    srvs[2] = &source;
    uavs[3] = &initial;
    let result = execute_compute_slots(&shader, [&[]; 8], srvs, uavs, [2, 1, 1]).unwrap();
    assert_eq!(result[3], [40, 30, 20, 10, 2, 80, 70, 60, 50, 2]);
    srvs[2] = &source[..7];
    assert!(execute_compute_slots(&shader, [&[]; 8], srvs, uavs, [2, 1, 1]).is_err());
    srvs[2] = &source[..4];
    assert!(execute_compute_slots(&shader, [&[]; 8], srvs, uavs, [2, 1, 1]).is_err());
}

fn shaders(index: u32) -> (Shader, Shader) {
    let mut vertex = vec![0x0001_0050, 0];
    emit(&mut vertex, 88 | (1 << 11), &[0x0010_70f2, 2, 0x5555]);
    emit(&mut vertex, 95, &[0x0010_10f2, 0]);
    emit(&mut vertex, 103, &[0x0010_20f2, 0, 1]);
    emit(&mut vertex, 101, &[0x0010_20f2, 1]);
    emit(&mut vertex, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    emit(
        &mut vertex,
        45,
        &[0x0010_20f2, 1, 0x0000_4001, index, 0x0010_7e46, 2],
    );
    emit(&mut vertex, 62, &[]);
    let mut pixel = vec![0x0000_0050, 0];
    emit(&mut pixel, 88 | (1 << 11), &[0x0010_70f2, 2, 0x4444]);
    emit(&mut pixel, 98 | (4 << 11), &[0x0010_10f2, 0]);
    emit(&mut pixel, 101, &[0x0010_20f2, 0]);
    emit(&mut pixel, 104, &[1]);
    emit(
        &mut pixel,
        45,
        &[0x0010_00f2, 0, 0x0000_4001, 0, 0x0010_7e46, 2],
    );
    emit(&mut pixel, 86, &[0x0010_00f2, 0, 0x0010_0e46, 0]);
    emit(
        &mut pixel,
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
        &mut pixel,
        0,
        &[0x0010_20f2, 0, 0x0010_0e46, 0, 0x0010_1e46, 0],
    );
    emit(&mut pixel, 62, &[]);
    (decode(vertex), decode(pixel))
}

#[test]
fn graphics_typed_buffers_are_stage_independent() {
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
        sampler: SamplerState {
            filter: Filter::Point,
            address_u: AddressMode::Clamp,
            address_v: AddressMode::Clamp,
        },
    };
    let (vertex, pixel) = shaders(1);
    let vertex_words = [0f32, 0., 0., 0., 0.25, 0.5, 0., 0.5].map(f32::to_bits);
    let pixel_words = [1, 0, 2, 1];
    let mut buffers = GraphicsBufferBindings::default();
    buffers.vertex[2] = &vertex_words;
    buffers.pixel[2] = &pixel_words;
    let draw = |vertex: &Shader| {
        render_bound_extended_resources(
            vertex,
            &pixel,
            &inputs,
            &state,
            RasterPassOptions::default(),
            None,
            &buffers,
        )
    };
    let result = draw(&vertex).unwrap();
    assert_eq!(result.colors[0], [128, 128, 128, 191].repeat(4));
    let (out_of_bounds, _) = shaders(2);
    assert!(draw(&out_of_bounds).is_err());
    let mut mixed = vertex.clone();
    mixed.instructions[0].data[0] = 0x5444;
    assert!(draw(&mixed).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_compute_typed_load_swizzle_and_element_count() {
    use xenora_dxbc::msl::compute_msl_slots;
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    let shader = compute();
    let elements = [10, 20, 30, 40, 50, 60, 70, 80];
    let initial = [99; 10];
    let mut srvs = [&[][..]; 8];
    let mut uavs = [&[][..]; 8];
    srvs[2] = &elements;
    uavs[3] = &initial;
    let source = compute_msl_slots(
        &shader,
        [0; 8],
        srvs.map(<[u32]>::len),
        uavs.map(<[u32]>::len),
        [2, 1, 1],
    )
    .unwrap();
    let result = gpu
        .run_dxbc_compute_slots(&source, [&[]; 8], srvs, uavs, [1, 1, 1], [2, 1, 1])
        .unwrap();
    assert_eq!(result[3], [40, 30, 20, 10, 2, 80, 70, 60, 50, 2]);
    assert_eq!(
        result,
        execute_compute_slots(&shader, [&[]; 8], srvs, uavs, [2, 1, 1]).unwrap()
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_graphics_typed_buffers_are_stage_independent() {
    use xenora_dxbc::{interp::SamplerLod, msl::graphics_msl_bound_with_stage_resources};
    use xenora_metal::{ColorWriteMask, DxbcCullMode, NativeCompute, dxbc as metal};
    use xenora_texture::SamplerDesc;
    let gpu = NativeCompute::new().expect("native Metal device");
    let positions = [
        [-1., 1., 0.25, 1.],
        [3., 1., 0.25, 1.],
        [-1., -3., 0.25, 1.],
    ];
    let (vertex, pixel) = shaders(1);
    let vertex_words = [0f32, 0., 0., 0., 0.25, 0.5, 0., 0.5].map(f32::to_bits);
    let pixel_words = [1, 0, 2, 1];
    let mut buffers = metal::GraphicsBufferInput::default();
    buffers.vertex[2] = &vertex_words;
    buffers.pixel[2] = &pixel_words;
    let source = graphics_msl_bound_with_stage_resources(
        &vertex,
        &pixel,
        None,
        &[SamplerLod::default(); 8],
        &[SamplerLod::default(); 8],
        false,
        buffers.vertex.map(<[u32]>::len),
        buffers.pixel.map(<[u32]>::len),
    )
    .unwrap();
    let clear = [127; 16];
    let colors = [metal::ColorInput {
        rgba8: &clear,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    let result = metal::render_pass_bound_extended_resources(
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
        None,
        &buffers,
    )
    .unwrap();
    assert_eq!(result.colors[0], [128, 128, 128, 191].repeat(4));
}
