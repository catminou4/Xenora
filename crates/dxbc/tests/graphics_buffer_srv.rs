// SPDX-License-Identifier: GPL-3.0-or-later
//! Stage-local raw and structured buffer SRV apertures.
use xenora_dxbc::{
    decode::Shader,
    interp::{
        AddressMode, AlphaBlend, BlendState, CullMode, Filter, GraphicsBufferBindings,
        RasterInputs, RasterPassOptions, RasterState, SamplerState,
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

fn shaders(index: u32) -> (Shader, Shader) {
    let mut vertex = vec![0x0001_0050, 0];
    emit(&mut vertex, 161, &[0x0010_70f2, 2]);
    emit(&mut vertex, 95, &[0x0010_10f2, 0]);
    emit(&mut vertex, 103, &[0x0010_20f2, 0, 1]);
    emit(&mut vertex, 101, &[0x0010_20f2, 1]);
    emit(&mut vertex, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    // VS loads four DWORDs from a raw SRV at t2.
    emit(
        &mut vertex,
        165,
        &[0x0010_20f2, 1, 0x0000_4001, 0, 0x0010_7e46, 2],
    );
    emit(&mut vertex, 62, &[]);
    let mut pixel = vec![0x0000_0050, 0];
    emit(&mut pixel, 162, &[0x0010_70f2, 2, 16]);
    emit(&mut pixel, 98 | (4 << 11), &[0x0010_10f2, 0]);
    emit(&mut pixel, 101, &[0x0010_20f2, 0]);
    emit(&mut pixel, 104, &[1]);
    // PS independently loads a 16-byte structured record from its t2.
    emit(
        &mut pixel,
        167,
        &[
            0x0010_00f2,
            0,
            0x0000_4001,
            index,
            0x0000_4001,
            0,
            0x0010_7e46,
            2,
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
fn stage_buffers_share_slot_numbers_but_not_storage() {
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
    let vertex_words = [0.25f32, 0., 0., 0.5].map(f32::to_bits);
    let pixel_words = [0f32, 0., 1., 0., 0., 0.5, 0., 0.5].map(f32::to_bits);
    let mut buffers = GraphicsBufferBindings::default();
    buffers.vertex[2] = &vertex_words;
    buffers.pixel[2] = &pixel_words;
    let result = render_bound_extended_resources(
        &vertex,
        &pixel,
        &inputs,
        &state,
        RasterPassOptions::default(),
        None,
        &buffers,
    )
    .unwrap();
    assert_eq!(result.colors[0], [64, 128, 0, 255].repeat(4));
    let (_, bad_pixel) = shaders(2);
    assert!(
        render_bound_extended_resources(
            &vertex,
            &bad_pixel,
            &inputs,
            &state,
            RasterPassOptions::default(),
            None,
            &buffers
        )
        .is_err()
    );
    buffers.pixel[2] = &pixel_words[..7];
    assert!(
        render_bound_extended_resources(
            &vertex,
            &pixel,
            &inputs,
            &state,
            RasterPassOptions::default(),
            None,
            &buffers
        )
        .is_err()
    );
    buffers.pixel[2] = &pixel_words;
    buffers.vertex[2] = &[];
    assert!(
        render_bound_extended_resources(
            &vertex,
            &pixel,
            &inputs,
            &state,
            RasterPassOptions::default(),
            None,
            &buffers
        )
        .is_err()
    );
}
