// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_d3d9::bytecode::{Dest, Instruction, Op, Register, RegisterKind, Source};
use xenora_d3d9::ffp::*;
use xenora_d3d9::interp::{Inputs, Sample};
use xenora_d3d9::raster::*;

fn scene(fvf: u32, mut state: FfpState) -> Scene {
    state.fvf = fvf;
    let (vertex, vertex_constants, pixel, pixel_constants) = synthesize(&state).unwrap();
    let vertices = [
        [-1., 1., 0.5, 1.],
        [1., 1., 0.5, 1.],
        [-1., -1., 0.5, 1.],
        [1., -1., 0.5, 1.],
    ]
    .map(|p| {
        let mut input = Inputs::default();
        input.inputs[0] = p;
        input.inputs[1] = [0., 0., 1., 1.];
        input.inputs[2] = [1., 0.5, 0., 1.];
        input.inputs[3] = [0.25, 0.25, 0., 1.];
        input
    })
    .to_vec();
    Scene {
        framebuffer: Framebuffer::new(4, 4, 1).unwrap(),
        draw: Draw {
            vertex_textures: vec![],
            vertex_samplers: vec![],
            geometry: None,
            vertices,
            indices: vec![0, 1, 2, 3],
            topology: Topology::TriangleStrip,
            vertex,
            pixel,
            vertex_constants,
            pixel_constants,
            textures: vec![],
            samplers: vec![],
            state: RasterState::new(4, 4),
        },
    }
}
fn light() -> Light {
    Light {
        kind: LightKind::Directional,
        diffuse: [1.; 4],
        ambient: [0.; 4],
        specular: [0.; 4],
        position: [0.; 3],
        direction: [0., 0., -1.],
        range: 0.,
        attenuation: [1., 0., 0.],
    }
}
#[test]
fn fixed_function_lit_texture_stage_full_viewport() {
    let fvf = FVF_XYZ | FVF_NORMAL | FVF_DIFFUSE | 0x100;
    let mut s = FfpState::new(fvf, RasterState::new(4, 4).viewport);
    s.lights.push(light());
    s.stages.push(Stage {
        color_op: TextureOp::Modulate,
        alpha_op: TextureOp::SelectArg1,
        ..Stage::default()
    });
    let mut scene = scene(fvf, s);
    scene.draw.textures = vec![Some(Texture::D2(vec![Mip {
        width: 1,
        height: 1,
        pixels: vec![[0.5, 1., 1., 1.]],
    }]))];
    let f = render(&scene).unwrap();
    assert_eq!(f.samples_passed, 16);
    assert_eq!(f.colors[0], vec![[128. / 255., 128. / 255., 0., 1.]; 16]);
    assert!(f.depth.iter().all(|v| (*v - 0.5).abs() < 1e-7));
}
#[test]
fn alpha_stencil_and_mrt_state() {
    let fvf = FVF_XYZ | FVF_NORMAL | FVF_DIFFUSE;
    let mut s = FfpState::new(fvf, RasterState::new(4, 4).viewport);
    s.lights.push(light());
    let mut scene = scene(fvf, s);
    scene.framebuffer = Framebuffer::new(4, 4, 2).unwrap();
    scene.draw.pixel.instructions.push(Instruction {
        op: Op::Mov,
        dst: Some(Dest::new(Register::new(RegisterKind::ColorOut, 1))),
        src: vec![Source::new(Register::new(RegisterKind::Const, 0))],
        literal: vec![],
        comparison: None,
        predicate: None,
        offset: 999,
    });
    scene.draw.state.stencil = Some(Stencil {
        reference: 3,
        front: StencilFace {
            pass: StencilOp::Replace,
            ..Default::default()
        },
        ..Default::default()
    });
    scene.draw.state.alpha_test = Some((Compare::Greater, 127));
    scene.draw.state.scissor = Some(Rect {
        left: 1,
        top: 1,
        right: 3,
        bottom: 3,
    });
    let f = render(&scene).unwrap();
    assert_eq!(f.samples_passed, 4);
    for i in 0..16 {
        let active = matches!(i, 5 | 6 | 9 | 10);
        assert_eq!(f.stencil[i], if active { 3 } else { 0 });
        assert_eq!(f.colors[1][i], if active { [1.; 4] } else { [0.; 4] });
    }
    scene.draw.state.alpha_test = Some((Compare::Less, 127));
    let reject = render(&scene).unwrap();
    assert_eq!(reject.samples_passed, 0);
    assert_eq!(reject.stencil, vec![0; 16]);
}
#[test]
fn mip_filters_cube_and_vertex_decode() {
    let m = Mip {
        width: 2,
        height: 2,
        pixels: vec![[1., 0., 0., 1.]; 4],
    };
    let n = Mip {
        width: 1,
        height: 1,
        pixels: vec![[0., 0., 1., 1.]],
    };
    let texture = Texture::D2(vec![m, n.clone()]);
    let sample = Sample {
        sampler: 0,
        coords: [0.5, 0.5, 0., 0.],
        lod: Some(0.5),
        bias: 0.,
        gradients: None,
    };
    let state = Sampler {
        mip: Filter::Linear,
        ..Default::default()
    };
    assert_eq!(sample_texture(&texture, state, sample), [0.5, 0., 0.5, 1.]);
    let cube = Texture::Cube(std::array::from_fn(|i| {
        vec![Mip {
            pixels: vec![[i as f32, 0., 0., 1.]],
            ..n.clone()
        }]
    }));
    assert_eq!(
        sample_texture(
            &cube,
            state,
            Sample {
                coords: [0., 0., -1., 0.],
                ..sample
            }
        ),
        [5., 0., 0., 1.]
    );
    assert_eq!(
        VertexFormat::D3dColor.decode(&[1, 2, 3, 4]).unwrap(),
        [3. / 255., 2. / 255., 1. / 255., 4. / 255.]
    );
    assert_eq!(
        VertexFormat::Short2N.decode(&[0, 128, 255, 127]).unwrap(),
        [-1., 1., 0., 1.]
    );
}
#[test]
fn binary16_known_values_and_round_trip() {
    for (float, half) in [
        (0., 0),
        (-0., 0x8000),
        (1., 0x3c00),
        (-2., 0xc000),
        (65504., 0x7bff),
        (2f32.powi(-24), 1),
    ] {
        assert_eq!(f32_to_half(float), half);
        assert_eq!(half_to_f32(half).to_bits(), float.to_bits());
    }
    for half in 0..=u16::MAX {
        if half & 0x7c00 != 0x7c00 {
            assert_eq!(f32_to_half(half_to_f32(half)), half);
        }
    }
}

#[test]
fn transformed_vertices_fog_and_unused_target() {
    let fvf = FVF_XYZRHW | FVF_DIFFUSE;
    let mut state = FfpState::new(fvf, RasterState::new(4, 4).viewport);
    state.fog = Some(Fog {
        start: 0.,
        end: 1.,
        color: [0., 0., 1., 1.],
    });
    let mut scene = scene(fvf, state);
    for (vertex, position) in scene.draw.vertices.iter_mut().zip([
        [0., 0., 0.5, 2.],
        [4., 0., 0.5, 2.],
        [0., 4., 0.5, 2.],
        [4., 4., 0.5, 2.],
    ]) {
        vertex.inputs[0] = position;
        vertex.inputs[1] = [1., 0., 0., 1.];
    }
    scene.framebuffer = Framebuffer::new(4, 4, 2).unwrap();
    scene.framebuffer.colors[1].fill([0., 1., 0., 1.]);
    let result = render(&scene).unwrap();
    assert_eq!(result.samples_passed, 16);
    assert_eq!(
        result.colors[0],
        vec![[128. / 255., 0., 128. / 255., 1.]; 16]
    );
    assert_eq!(result.colors[1], scene.framebuffer.colors[1]);
}
#[test]
fn instance_stream_frequency_and_layout() {
    let positions: Vec<u8> = [1., 2., 3., 4.]
        .iter()
        .flat_map(|v: &f32| v.to_le_bytes())
        .collect();
    let colors = [255, 0, 0, 255, 0, 255, 0, 255];
    let elements = [
        VertexElement {
            stream: 0,
            offset: 0,
            format: VertexFormat::Float2,
            register: 0,
        },
        VertexElement {
            stream: 1,
            offset: 0,
            format: VertexFormat::Ubyte4N,
            register: 4,
        },
    ];
    let streams = [
        VertexStream {
            bytes: &positions,
            offset: 0,
            stride: 8,
            instance_step: None,
        },
        VertexStream {
            bytes: &colors,
            offset: 0,
            stride: 4,
            instance_step: Some(2),
        },
    ];
    let (vertices, indices) = expand_inputs(&elements, &streams, &[1, 0], 4).unwrap();
    assert_eq!(indices, (0..8).collect::<Vec<_>>());
    for (i, v) in vertices.iter().enumerate() {
        assert_eq!(
            v.inputs[0],
            if i % 2 == 0 {
                [3., 4., 0., 1.]
            } else {
                [1., 2., 0., 1.]
            }
        );
        assert_eq!(
            v.inputs[4],
            if i < 4 {
                [1., 0., 0., 1.]
            } else {
                [0., 1., 0., 1.]
            }
        );
    }
    assert!(expand_inputs(&elements, &streams, &[2], 1).is_err());
}

#[test]
fn fvf_semantics_preserve_storage_order_and_coordinate_sizes() {
    use xenora_d3d9::bytecode::Usage;
    // Texcoord set zero has three components; set one has one component.
    let fvf = FVF_XYZ | FVF_NORMAL | FVF_DIFFUSE | FVF_SPECULAR | 0x200 | (1 << 16) | (3 << 18);
    let declaration = fvf_declaration(fvf).unwrap();
    let semantic = fvf_semantics(fvf).unwrap();
    let expected = [
        (0, VertexFormat::Float3, Usage::Position, 0),
        (12, VertexFormat::Float3, Usage::Normal, 0),
        (24, VertexFormat::D3dColor, Usage::Color, 0),
        (28, VertexFormat::D3dColor, Usage::Color, 1),
        (32, VertexFormat::Float3, Usage::TexCoord, 0),
        (44, VertexFormat::Float1, Usage::TexCoord, 1),
    ];
    for (register, ((element, usage, index), &(offset, format, expected_usage, expected_index))) in
        semantic.iter().zip(&expected).enumerate()
    {
        assert_eq!(
            (
                element.stream,
                element.register,
                element.offset,
                element.format
            ),
            (0, register, offset, format)
        );
        assert_eq!((*usage, *index), (expected_usage, expected_index));
        assert_eq!(declaration[register].offset, element.offset);
    }
    assert_eq!(semantic.len(), expected.len());
}
#[test]
fn cube_mipmap_uses_direction_projection_gradient() {
    let cube = Texture::Cube(std::array::from_fn(|_| {
        [8, 4, 2, 1]
            .into_iter()
            .enumerate()
            .map(|(level, size)| Mip {
                width: size,
                height: size,
                pixels: vec![[level as f32, 0., 0., 1.]; (size * size) as usize],
            })
            .collect()
    }));
    let sampler = Sampler {
        mip: Filter::Point,
        ..Sampler::default()
    };
    let request = Sample {
        sampler: 0,
        coords: [2., 0., 0., 0.],
        lod: None,
        bias: 0.,
        gradients: Some([[0., 0., 1., 0.], [0.; 4]]),
    };
    // +X projects z as -z / (2*x); width eight yields a two-texel footprint.
    assert_eq!(sample_texture(&cube, sampler, request), [1., 0., 0., 1.]);
    // A radial derivative leaves the projected coordinates unchanged.
    assert_eq!(
        sample_texture(
            &cube,
            sampler,
            Sample {
                gradients: Some([[1., 0., 0., 0.], [0.; 4]]),
                ..request
            }
        ),
        [0., 0., 0., 1.]
    );
    // Off-axis radial motion also cancels in the quotient derivative.
    assert_eq!(
        sample_texture(
            &cube,
            sampler,
            Sample {
                coords: [2., 0., 1., 0.],
                gradients: Some([[2., 0., 1., 0.], [0.; 4]]),
                ..request
            }
        ),
        [0., 0., 0., 1.]
    );
    // Explicit level bypasses gradient-based LOD.
    assert_eq!(
        sample_texture(
            &cube,
            sampler,
            Sample {
                lod: Some(2.),
                ..request
            }
        ),
        [2., 0., 0., 1.]
    );
}
#[test]
fn native_geometry_matches_expanded_triangle_list() {
    let fvf = FVF_XYZ | FVF_DIFFUSE;
    let mut state = FfpState::new(fvf, RasterState::new(4, 4).viewport);
    state.lighting = false;
    let mut scene = scene(fvf, state);
    let mut bytes = Vec::new();
    for position in [
        [-1.0_f32, 1., 0.5],
        [1., 1., 0.5],
        [-1., -1., 0.5],
        [1., -1., 0.5],
    ] {
        for component in position {
            bytes.extend_from_slice(&component.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0, 255, 255]);
    }
    let elements = fvf_declaration(fvf).unwrap();
    let original_indices = vec![0, 1, 2, 2, 1, 3];
    let streams = [VertexStream {
        bytes: &bytes,
        offset: 0,
        stride: 16,
        instance_step: None,
    }];
    let (vertices, indices) = expand_inputs(&elements, &streams, &original_indices, 1).unwrap();
    scene.draw.topology = Topology::TriangleList;
    scene.draw.vertices = vertices;
    scene.draw.indices = indices;
    let expanded = render(&scene).unwrap();
    scene.draw.geometry = Some(Geometry {
        elements,
        streams: vec![OwnedVertexStream {
            bytes,
            offset: 0,
            stride: 16,
            instance_step: None,
        }],
        indices: original_indices,
        instances: 1,
        index_width: 2,
    });
    validate(&scene).unwrap();
    let raw = render(&scene).unwrap();
    assert_eq!(raw.colors, expanded.colors);
    assert_eq!(raw.samples_passed, 16);
    assert_eq!(raw.colors[0], vec![[1., 0., 0., 1.]; 16]);
    scene.draw.vertices[0].inputs[0][0] = 0.;
    assert!(validate(&scene).is_err());
}

#[test]
fn empty_geometry_has_bounded_instance_count() {
    assert!(expand_inputs(&[], &[], &[], usize::MAX).is_err());
    assert!(expand_inputs(&[], &[], &[], 0).is_err());
    let (vertices, indices) = expand_inputs(&[], &[], &[], 1).unwrap();
    assert!(vertices.is_empty() && indices.is_empty());
}
