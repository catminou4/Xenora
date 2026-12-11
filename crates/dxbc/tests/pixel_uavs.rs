// SPDX-License-Identifier: GPL-3.0-or-later
//! Pixel-stage vector stores and deterministic per-fragment UAV ownership.
use xenora_dxbc::{
    decode::Shader,
    interp::{
        AddressMode, AlphaBlend, BlendState, CullMode, Filter, GraphicsBufferBindings,
        GraphicsUavBindings, RasterInputs, RasterPassOptions, RasterState, SamplerState,
        render_bound_extended_uavs,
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

fn pixel(competing: bool, mask: u32, offset: u32) -> Shader {
    let mut words = vec![0x0000_0050, 0];
    emit(&mut words, 157, &[0x0011_e0f2, 1]);
    emit(&mut words, 158, &[0x0011_e0f2, 2, 16]);
    emit(&mut words, 98 | (4 << 11), &[0x0010_10f2, 0]);
    emit(&mut words, 101, &[0x0010_20f2, 0]);
    emit(&mut words, 104, &[4]);
    // r0.x = uint(v0.x) + 2 * uint(v0.y), raw address r1.x = 16*r0.x.
    emit(&mut words, 28, &[0x0010_0032, 0, 0x0010_1e46, 0]);
    emit(
        &mut words,
        41,
        &[0x0010_0022, 0, 0x0010_001a, 0, 0x0000_4001, 1],
    );
    emit(
        &mut words,
        30,
        &[0x0010_0012, 0, 0x0010_0006, 0, 0x0010_001a, 0],
    );
    if competing {
        emit(&mut words, 54, &[0x0010_0012, 0, 0x0000_4001, 0]);
    }
    emit(
        &mut words,
        41,
        &[0x0010_0012, 1, 0x0010_0006, 0, 0x0000_4001, 4],
    );
    // Four raw words in reverse source swizzle order.
    emit(
        &mut words,
        54,
        &[0x0010_00f2, 2, 0x0000_40f2, 10, 20, 30, 40],
    );
    emit(
        &mut words,
        166,
        &[0x0011_e002 | (mask << 4), 1, 0x0010_0006, 1, 0x0010_01b6, 2],
    );
    // Three structured words at offset four; record x remains untouched.
    emit(
        &mut words,
        54,
        &[0x0010_00f2, 2, 0x0000_40f2, 100, 200, 300, 400],
    );
    emit(
        &mut words,
        168,
        &[
            0x0011_e072,
            2,
            0x0010_0006,
            0,
            0x0000_4001,
            offset,
            0x0010_0e46,
            2,
        ],
    );
    // Returning atomic add on first raw word, then same-fragment raw/UAV read.
    emit(
        &mut words,
        180,
        &[
            0x0010_0012,
            3,
            0x0011_e012,
            1,
            0x0010_0006,
            1,
            0x0000_4001,
            2,
        ],
    );
    emit(
        &mut words,
        165,
        &[0x0010_0012, 2, 0x0010_0006, 1, 0x0011_e006, 1],
    );
    // The old atomic return is 40, the new value 42. Store these to a
    // separate structured record's first DWORD so the test checks both.
    emit(
        &mut words,
        30,
        &[0x0010_0012, 3, 0x0010_0006, 3, 0x0010_0006, 2],
    );
    emit(
        &mut words,
        168,
        &[
            0x0011_e012,
            2,
            0x0010_0006,
            0,
            0x0000_4001,
            0,
            0x0010_0006,
            3,
        ],
    );
    emit(
        &mut words,
        54,
        &[0x0010_20f2, 0, 0x0000_40f2, 0, 0, 0, 1f32.to_bits()],
    );
    emit(&mut words, 62, &[]);
    decode(words)
}

#[test]
fn pixel_uav_vector_stores_returning_atomics_and_ownership() {
    let positions = [
        [-1., 1., 0.25, 1.],
        [3., 1., 0.25, 1.],
        [-1., -3., 0.25, 1.],
    ];
    let coordinates = [[0.; 4], [4., 0., 0., 0.], [0., 4., 0., 0.]];
    let inputs = RasterInputs {
        vertices: &positions,
        auxiliary: &coordinates,
        vertex_cbv: &[],
        extent: [2, 2],
        color: &[127; 16],
        depth: None,
        texture: None,
    };
    let mut state = RasterState {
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
    let initial = [77u32; 16];
    let mut uavs = GraphicsUavBindings::default();
    uavs.pixel[1] = &initial;
    uavs.pixel[2] = &initial;
    let vertex = vertex();
    let draw = |pixel: &Shader, state: &RasterState| {
        render_bound_extended_uavs(
            &vertex,
            pixel,
            &inputs,
            state,
            RasterPassOptions::default(),
            None,
            &GraphicsBufferBindings::default(),
            &uavs,
        )
    };
    let (result, output) = draw(&pixel(false, 15, 4), &state).unwrap();
    assert_eq!(result.colors[0], [0, 0, 0, 255].repeat(4));
    assert_eq!(output[1], [42, 30, 20, 10].repeat(4));
    assert_eq!(output[2], [82, 100, 200, 300].repeat(4));
    assert_eq!(initial, [77; 16]);
    assert!(draw(&pixel(true, 15, 4), &state).is_err());
    assert!(draw(&pixel(false, 5, 4), &state).is_err());
    assert!(draw(&pixel(false, 15, 8), &state).is_err());
    // Each uncovered helper would address a different record. Only the one
    // actually covered pixel may update its UAV region.
    state.scissor = Some([0, 0, 1, 1]);
    let (_, output) = draw(&pixel(false, 15, 4), &state).unwrap();
    assert_eq!(&output[1][..4], &[42, 30, 20, 10]);
    assert_eq!(&output[2][..4], &[82, 100, 200, 300]);
    assert_eq!(&output[1][4..], &[77; 12]);
    assert_eq!(&output[2][4..], &[77; 12]);
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_pixel_uavs_exclude_uncovered_and_scissored_invocations() {
    use xenora_dxbc::{interp::SamplerLod, msl::graphics_msl_bound_with_stage_uavs};
    use xenora_metal::{ColorWriteMask, DxbcCullMode, NativeCompute, dxbc as metal};
    use xenora_texture::SamplerDesc;
    let gpu = NativeCompute::new().expect("native Metal device");
    let vertex = vertex();
    let pixel = pixel(false, 15, 4);
    let initial = [77u32; 16];
    let mut bindings = GraphicsUavBindings::default();
    bindings.pixel[1] = &initial;
    bindings.pixel[2] = &initial;
    let native = metal::GraphicsUavInput {
        pixel: bindings.pixel,
    };
    let source = graphics_msl_bound_with_stage_uavs(
        &vertex,
        &pixel,
        None,
        &[SamplerLod::default(); 8],
        &[SamplerLod::default(); 8],
        false,
        [0; 8],
        [0; 8],
        bindings.pixel.map(<[u32]>::len),
    )
    .unwrap();
    let clear = [127; 16];
    let colors = [metal::ColorInput {
        rgba8: &clear,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    let viewport = [0., 0., 2., 2., 0., 1.];
    // The oversized primitive covers all four pixels. A scissor leaves only
    // the top-left sample. The smaller primitive also covers only top-left,
    // but because its descending diagonal is exclusive on the pixel centers.
    for (size, scissor, covered) in [(4., None, 4), (4., Some([0, 0, 1, 1]), 1), (2., None, 1)] {
        let positions = [
            [-1., 1., 0.25, 1.],
            [size - 1., 1., 0.25, 1.],
            [-1., 1. - size, 0.25, 1.],
        ];
        let coordinates = [[0.; 4], [size, 0., 0., 0.], [0., size, 0., 0.]];
        let cpu_state = RasterState {
            viewport,
            scissor,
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
        let cpu = render_bound_extended_uavs(
            &vertex,
            &pixel,
            &RasterInputs {
                vertices: &positions,
                auxiliary: &coordinates,
                vertex_cbv: &[],
                extent: [2, 2],
                color: &clear,
                depth: None,
                texture: None,
            },
            &cpu_state,
            RasterPassOptions::default(),
            None,
            &GraphicsBufferBindings::default(),
            &bindings,
        )
        .unwrap();
        let (result, output) = metal::render_pass_bound_extended_uavs(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &positions,
                auxiliary: &coordinates,
                vertex_cbv: &[],
                extent: [2, 2],
                colors: &colors,
                depth: None,
                texture: None,
            },
            metal::RasterPassState {
                viewport,
                scissor,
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
            &metal::GraphicsBufferInput::default(),
            &native,
        )
        .unwrap();
        let mut expected_color = clear;
        let mut expected_raw = initial;
        let mut expected_structured = initial;
        for record in 0..covered {
            let start = record * 4;
            expected_color[start..start + 4].copy_from_slice(&[0, 0, 0, 255]);
            expected_raw[start..start + 4].copy_from_slice(&[42, 30, 20, 10]);
            expected_structured[start..start + 4].copy_from_slice(&[82, 100, 200, 300]);
        }
        assert_eq!(cpu.0.colors[0], expected_color);
        assert_eq!(cpu.1[1], expected_raw);
        assert_eq!(cpu.1[2], expected_structured);
        assert_eq!(result.colors[0], expected_color);
        assert_eq!(output[1], expected_raw);
        assert_eq!(output[2], expected_structured);
        assert_eq!(output, cpu.1);
    }
}
