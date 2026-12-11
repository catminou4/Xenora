// SPDX-License-Identifier: GPL-3.0-or-later
//! Cube edge and corner sampling against independently derived face weights.
use xenora_dxbc::{
    dimensional_texture::{DimensionalTexture, TextureDimension, TextureLevel},
    interp::{AddressMode, Filter},
};

fn cube() -> DimensionalTexture {
    let rgba8 = [128, 0, 64, 0, 192, 0]
        .into_iter()
        .flat_map(|red| [red, 0, 0, 255].repeat(4))
        .collect();
    DimensionalTexture {
        dimension: TextureDimension::Cube,
        levels: vec![TextureLevel {
            width: 2,
            height: 2,
            depth: 6,
            rgba8,
        }],
    }
}

fn cases() -> [([f32; 3], Filter, u8); 3] {
    [
        // +X left edge: 5/8 primary (128), 3/8 +Z (192).
        ([1.0, 0.0, 0.875], Filter::Linear, 152),
        // +X top-left corner: 9/16 primary plus corner, 5/32 +Z,
        // and 9/32 +Y; corner average equals primary for these colors.
        ([1.0, 0.875, 0.75], Filter::Linear, 120),
        // Equal major-axis magnitudes choose Y before X.
        ([1.0, 1.0, 0.0], Filter::Point, 64),
    ]
}

#[test]
fn cube_cross_face_and_corner_weights() {
    let texture = cube();
    for (direction, filter, red) in cases() {
        assert_eq!(
            texture
                .sample(
                    direction,
                    0.0,
                    filter,
                    Filter::Point,
                    [AddressMode::Clamp; 3]
                )
                .unwrap(),
            [f32::from(red) / 255.0, 0.0, 0.0, 1.0]
        );
    }
    // The normative missing corner tap is shared by all three faces.
    // With primary 0, +Y 96, +Z 192 and equal off-edge weights 3/8,
    // the result is 15/64*(96+192) + 9/64*96 = 81.
    let mut texture = cube();
    for (index, red) in [0, 0, 96, 0, 192, 0].into_iter().enumerate() {
        for texel in texture.levels[0].rgba8[index * 16..index * 16 + 16]
            .as_chunks_mut::<4>()
            .0
        {
            texel[0] = red;
        }
    }
    assert_eq!(
        texture
            .sample(
                [1.0, 0.875, 0.875],
                0.0,
                Filter::Linear,
                Filter::Point,
                [AddressMode::Clamp; 3]
            )
            .unwrap(),
        [81.0 / 255.0, 0.0, 0.0, 1.0]
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_cube_cross_face_and_corner_weights() {
    use xenora_dxbc::{container::Container, decode::Shader, msl::graphics_msl_bound};
    use xenora_metal::{ColorWriteMask, DxbcCullMode, NativeCompute, dxbc as metal};
    use xenora_texture::{FilterMode, SamplerDesc};
    let mut words = vec![0x0000_0050u32, 0];
    let mut emit = |op, operands: &[u32]| {
        words.push(op | (((operands.len() + 1) as u32) << 24));
        words.extend(operands);
    };
    emit(88 | (6 << 11), &[0x0010_70f2, 6, 0x5555]);
    emit(90, &[0x0010_6000, 3]);
    emit(98 | (2 << 11), &[0x0010_10f2, 0]);
    emit(101, &[0x0010_20f2, 0]);
    emit(
        72,
        &[
            0x0010_20f2,
            0,
            0x0010_1e46,
            0,
            0x0010_7e46,
            6,
            0x0010_6000,
            3,
            0x0000_4001,
            0,
        ],
    );
    emit(62, &[]);
    words[1] = words.len() as u32;
    let ps = Shader::decode(
        &words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let vs = Container::parse(include_bytes!("../../../fixtures/dxbc/vertex.dxbc"))
        .unwrap()
        .shader()
        .unwrap();
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    let gpu = NativeCompute::new().expect("native Metal device");
    let texture = cube();
    let levels = [metal::TextureLevelInput {
        width: 2,
        height: 2,
        depth: 6,
        rgba8: &texture.levels[0].rgba8,
    }];
    let mut textures = [None; 8];
    textures[6] = Some(metal::GraphicsTextureInput::Dimensional(
        metal::DimensionalTextureInput {
            dimension: metal::TextureDimension::Cube,
            levels: &levels,
        },
    ));
    let positions = [
        [-1.0, 1.0, 0.0, 1.0],
        [-1.0, -3.0, 0.0, 1.0],
        [3.0, 1.0, 0.0, 1.0],
    ];
    let initial = [0; 64];
    let colors = [metal::ColorInput {
        rgba8: &initial,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    for (direction, filter, red) in cases() {
        let cb = [
            0.0,
            0.0,
            0.0,
            0.0,
            direction[0],
            direction[1],
            direction[2],
            1.0,
        ]
        .map(f32::to_bits);
        let filter = match filter {
            Filter::Point => FilterMode::Nearest,
            Filter::Linear => FilterMode::Linear,
        };
        let mut samplers = [None; 8];
        samplers[3] = Some(metal::GraphicsSamplerInput {
            desc: SamplerDesc {
                min_filter: filter,
                mag_filter: filter,
                ..SamplerDesc::nearest_clamp()
            },
            comparison: None,
            address_w: xenora_texture::AddressMode::ClampToEdge,
        });
        let sampling = metal::GraphicsSamplingInput {
            extra_vertex_registers: &[],
            textures,
            samplers,
            vertex_constants: [&[]; 8],
            pixel_constants: [&[]; 8],
        };
        let pass = metal::RasterPassState {
            viewport: [0.0, 0.0, 4.0, 4.0, 0.0, 1.0],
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
        };
        let result = metal::render_pass_bound_slots(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &positions,
                auxiliary: &[[0.0; 4]; 3],
                vertex_cbv: &cb,
                extent: [4, 4],
                colors: &colors,
                depth: None,
                texture: None,
            },
            pass,
            &sampling,
            None,
        )
        .unwrap();
        assert_eq!(
            result.colors[0],
            [red, 0, 0, 255].repeat(16),
            "direction {direction:?}"
        );
    }
}
