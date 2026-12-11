// SPDX-License-Identifier: GPL-3.0-or-later

#![cfg(feature = "gpu-tests")]

use xenora_d3d9::{
    bytecode::parse,
    interp::{Constants, Inputs, Vec4},
    raster::{
        Blend, BlendChannel, BlendFactor, BlendOp, ColorFormat, Compare, Cull, DepthFormat, Draw,
        Framebuffer, Geometry, Mip, OwnedVertexStream, RasterState, Sampler, Scene, Stencil,
        StencilFace, StencilOp, Texture, Topology, VertexElement, VertexFormat, VertexStream,
        expand_inputs, render,
    },
};
use xenora_metal::{NativeCompute, d3d9};

const VS: &[u32] = &[
    0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, // dcl_position v0
    0x0200001f, 0x80000000, 0xe00f0000, // dcl_position o0
    0x02000001, 0xe00f0000, 0x90e40000, // mov o0, v0
    0x0000ffff,
];
const PS_MRT: &[u32] = &[
    0xffff0300, 0x02000001, 0x800f0800, 0xa0e40000, // mov oC0, c0
    0x02000001, 0x800f0801, 0xa0e40001, // mov oC1, c1
    0x0000ffff,
];
const PS_TEX: &[u32] = &[
    0xffff0300, 0x0200001f, 0x90000000, 0xa00f0800, // dcl_2d s0
    0x0300005f, 0x800f0000, 0xa0e40000, 0xa0e40800, // texldl r0, c0, s0
    0x02000001, 0x800f0800, 0x80e40000, // mov oC0, r0
    0x0000ffff,
];

fn fullscreen_quad() -> Vec<Inputs> {
    [
        [-1.0, 1.0, 0.5, 1.0],
        [1.0, 1.0, 0.5, 1.0],
        [-1.0, -1.0, 0.5, 1.0],
        [1.0, -1.0, 0.5, 1.0],
    ]
    .into_iter()
    .map(|position| {
        let mut input = Inputs::default();
        input.inputs[0] = position;
        input
    })
    .collect()
}

fn quad_scene(fragment: &[u32], targets: usize) -> Scene {
    Scene {
        framebuffer: Framebuffer::new(4, 4, targets).expect("framebuffer"),
        draw: Draw {
            geometry: None,
            vertices: fullscreen_quad(),
            indices: vec![0, 1, 2, 1, 3, 2],
            topology: Topology::TriangleList,
            vertex: parse(VS).expect("vertex shader"),
            pixel: parse(fragment).expect("pixel shader"),
            vertex_constants: Constants::default(),
            pixel_constants: Constants::default(),
            vertex_textures: vec![],
            vertex_samplers: vec![],
            textures: vec![],
            samplers: vec![],
            state: RasterState::new(4, 4),
        },
    }
}

fn check(gpu: &NativeCompute, scene: &Scene, expected: &[Vec4], samples: u64) -> Framebuffer {
    let software = render(scene).expect("CPU reference");
    let native = d3d9::render(gpu, scene).expect("native Metal draw");
    assert_eq!(native.colors, software.colors);
    assert_eq!(native.depth, software.depth);
    assert_eq!(native.stencil, software.stencil);
    assert_eq!(native.samples_passed, software.samples_passed);
    assert_eq!(native.samples_passed, samples);
    for (slot, color) in expected.iter().enumerate() {
        assert_eq!(native.colors[slot], vec![*color; 16]);
    }
    native
}

#[test]
fn native_mrt_stencil_and_alpha_test() {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let mut scene = quad_scene(PS_MRT, 2);
    let red = [1., 0., 0., 1.];
    let green = [0., 1., 0., 1.];
    scene.draw.pixel_constants.float[0] = red;
    scene.draw.pixel_constants.float[1] = green;
    scene.draw.state.stencil = Some(Stencil {
        reference: 7,
        front: StencilFace {
            pass: StencilOp::Replace,
            ..StencilFace::default()
        },
        ..Stencil::default()
    });
    let out = check(&gpu, &scene, &[red, green], 16);
    assert_eq!(out.stencil, vec![7; 16]);
    assert_eq!(out.depth, vec![8_388_608.0 / 16_777_215.0; 16]);

    scene.framebuffer = out;
    scene.draw.state.alpha_test = Some((Compare::Less, 8));
    scene.draw.pixel_constants.float[0] = green;
    scene.draw.pixel_constants.float[1] = red;
    let out = check(&gpu, &scene, &[red, green], 0);
    assert_eq!(out.stencil, vec![7; 16]);
}

#[test]
fn native_explicit_mip_sampling() {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let mut scene = quad_scene(PS_TEX, 1);
    let red = [1., 0., 0., 1.];
    let blue = [0., 0., 1., 1.];
    scene.draw.textures = vec![Some(Texture::D2(vec![
        Mip {
            width: 2,
            height: 2,
            pixels: vec![red; 4],
        },
        Mip {
            width: 1,
            height: 1,
            pixels: vec![blue],
        },
    ]))];
    scene.draw.samplers = vec![Sampler {
        mip: xenora_d3d9::raster::Filter::Point,
        ..Sampler::default()
    }];
    scene.draw.pixel_constants.float[0] = [0.25, 0.25, 0., 1.];
    check(&gpu, &scene, &[blue], 16);
}

#[test]
fn native_d24_depth_equality_stencil_and_bias_across_passes() {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let mut scene = quad_scene(PS_MRT, 2);
    let red = [1., 0., 0., 1.];
    let green = [0., 1., 0., 1.];
    // Clip depth increases by 1/16 per pixel horizontally. The supplied
    // constant bias is 1/16 and slope bias is 2, so z advances by 3/16.
    for (i, vertex) in scene.draw.vertices.iter_mut().enumerate() {
        vertex.inputs[0][2] = if i % 2 == 0 { 0.25 } else { 0.5 };
    }
    scene.draw.state.depth_bias = 0.0625;
    scene.draw.state.slope_scaled_depth_bias = 2.0;
    scene.draw.pixel_constants.float[0] = red;
    scene.draw.pixel_constants.float[1] = red;
    scene.draw.state.stencil = Some(Stencil {
        reference: 3,
        front: StencilFace {
            pass: StencilOp::Replace,
            ..StencilFace::default()
        },
        ..Stencil::default()
    });
    let first = check(&gpu, &scene, &[red, red], 16);
    for (i, &actual) in first.depth.iter().enumerate() {
        let z = 0.4375 + (i % 4) as f64 * 0.0625;
        let expected = (z * 16_777_215.0).round_ties_even() as f32 / 16_777_215.0;
        assert_eq!(actual, expected, "depth pixel {i}");
    }
    assert_eq!(first.stencil, vec![3; 16]);

    scene.framebuffer = first;
    scene.draw.pixel_constants.float[0] = green;
    scene.draw.pixel_constants.float[1] = green;
    scene.draw.state.depth_func = Compare::Equal;
    scene.draw.state.stencil = Some(Stencil {
        reference: 3,
        front: StencilFace {
            func: Compare::Equal,
            pass: StencilOp::IncrementSaturate,
            ..StencilFace::default()
        },
        ..Stencil::default()
    });
    let equal = check(&gpu, &scene, &[green, green], 16);
    assert_eq!(equal.stencil, vec![4; 16]);
    assert_eq!(equal.depth, scene.framebuffer.depth);

    scene.framebuffer = equal;
    scene.draw.state.depth_bias = 0.0;
    scene.draw.state.slope_scaled_depth_bias = 0.0;
    scene.draw.pixel_constants.float[0] = red;
    scene.draw.pixel_constants.float[1] = red;
    scene.draw.state.stencil = Some(Stencil {
        reference: 4,
        front: StencilFace {
            func: Compare::Equal,
            depth_fail: StencilOp::Zero,
            ..StencilFace::default()
        },
        ..Stencil::default()
    });
    let mismatch = check(&gpu, &scene, &[green, green], 0);
    assert_eq!(mismatch.stencil, vec![0; 16]);
    assert_eq!(mismatch.depth, scene.framebuffer.depth);
}

// Original shader words. All nine typed attributes affect either the
// geometric position or an output, so Metal fetch cannot be optimized away.
const VS_TYPED: &[u32] = &[
    0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, // POSITION0 v0
    0x0200001f, 0x8000000a, 0x900f0001, // COLOR0 v1
    0x0200001f, 0x80000005, 0x900f0002, // TEXCOORD0 v2
    0x0200001f, 0x80010005, 0x900f0003, 0x0200001f, 0x80020005, 0x900f0004, 0x0200001f, 0x80030005,
    0x900f0005, 0x0200001f, 0x80040005, 0x900f0006, 0x0200001f, 0x80050005, 0x900f0007, 0x0200001f,
    0x80060005, 0x900f0008, 0x0200001f, 0x80000000, 0xe00f0000, // POSITION0 o0
    0x0200001f, 0x8000000a, 0xe00f0001, // COLOR0 o1
    0x0200001f, 0x8001000a, 0xe00f0002, // COLOR1 o2
    0x02000001, 0xe00f0000, 0x90e40000, // mov o0,v0
    0x03000002, 0xe0030000, 0x90e40000, 0x90e40006, // add o0.xy,v0,v6
    0x03000002, 0x800f0000, 0x90e40001, 0x90e40002, // add r0,v1,v2
    0x03000002, 0x800f0000, 0x80e40000, 0x90e40003, // add r0,r0,v3
    0x03000005, 0xe00f0001, 0x80e40000, 0x90e40007, // mul o1,r0,v7
    0x03000002, 0x800f0001, 0x90e40004, 0x90e40005, // add r1,v4,v5
    0x03000002, 0x800f0001, 0x80e40001, 0x90e40008, // add r1,r1,v8
    0x03000003, 0xe00f0002, 0x80e40001, 0xa0e40000, // sub o2,r1,c0
    0x0000ffff,
];
const PS_TYPED: &[u32] = &[
    0xffff0300, 0x0200001f, 0x8000000a, 0x900f0000, 0x0200001f, 0x8001000a, 0x900f0001, 0x02000001,
    0x800f0800, 0x90e40000, 0x02000001, 0x800f0801, 0x90e40001, 0x0000ffff,
];

#[test]
fn native_typed_vertex_formats_and_step_rate_instancing() {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let mut scene = quad_scene(PS_TYPED, 2);
    scene.draw.vertex = parse(VS_TYPED).expect("typed vertex shader");
    scene.draw.vertex_constants.float[0] = [0., 0., 0., 1.];

    let mut vertices = Vec::new();
    for position in [
        [-1_f32, 1., 0.5],
        [0., 1., 0.5],
        [-1., -1., 0.5],
        [0., -1., 0.5],
    ] {
        vertices.extend(position.into_iter().flat_map(f32::to_le_bytes));
        vertices.extend([0, 0, 255, 255]); // D3DCOLOR red
        vertices.extend([0, 1, 0, 0]); // UBYTE4 green of numeric value 1
        vertices.extend([0, 0, 255, 0]); // UBYTE4N blue
        vertices.extend(1_f32.to_le_bytes()); // FLOAT1 contributes red
        vertices.extend([0_i16, 32767].into_iter().flat_map(i16::to_le_bytes)); // SHORT2N green
    }
    // Prefix bytes exercise the guest SetStreamSource offset independently
    // from each attribute's offset within the record.
    let mut instances = vec![0x55; 4];
    for (offset, color) in [
        ([0_f32, 0.], [1_f32, 0., 1., 1.]),
        ([1., 0.], [0., 1., 1., 1.]),
    ] {
        instances.extend(offset.into_iter().flat_map(f32::to_le_bytes));
        instances.extend(color.into_iter().flat_map(f32::to_le_bytes));
        instances.extend([0_i16, 0, 32767, 0].into_iter().flat_map(i16::to_le_bytes));
    }
    let elements = [
        (0, 0, VertexFormat::Float3),
        (0, 12, VertexFormat::D3dColor),
        (0, 16, VertexFormat::Ubyte4),
        (0, 20, VertexFormat::Ubyte4N),
        (0, 24, VertexFormat::Float1),
        (0, 28, VertexFormat::Short2N),
        (1, 0, VertexFormat::Float2),
        (1, 8, VertexFormat::Float4),
        (1, 24, VertexFormat::Short4N),
    ]
    .into_iter()
    .enumerate()
    .map(|(register, (stream, offset, format))| VertexElement {
        stream,
        offset,
        format,
        register,
    })
    .collect::<Vec<_>>();
    let streams = vec![
        OwnedVertexStream {
            bytes: vertices,
            offset: 0,
            stride: 32,
            instance_step: None,
        },
        OwnedVertexStream {
            bytes: instances,
            offset: 4,
            stride: 32,
            instance_step: Some(2),
        },
    ];
    let indices = vec![0, 1, 2, 1, 3, 2];
    let views = streams
        .iter()
        .map(|stream| VertexStream {
            bytes: &stream.bytes,
            offset: stream.offset,
            stride: stream.stride,
            instance_step: stream.instance_step,
        })
        .collect::<Vec<_>>();
    let (vertices, expanded) =
        expand_inputs(&elements, &views, &indices, 4).expect("typed CPU expansion");
    scene.draw.vertices = vertices;
    scene.draw.indices = expanded;
    scene.draw.geometry = Some(Geometry {
        elements,
        streams,
        indices,
        instances: 4,
        index_width: 2,
    });
    let left = [1., 0., 1., 1.];
    let right = [0., 1., 1., 1.];
    // Four actual instances: each half is drawn twice by stepRate=2.
    // Native visibility must count all 32 covered samples exactly.
    let cpu = render(&scene).expect("typed CPU reference");
    for index_width in [2, 4] {
        scene.draw.geometry.as_mut().unwrap().index_width = index_width;
        let native = d3d9::render(&gpu, &scene).expect("typed native fetch");
        assert_eq!(native.colors, cpu.colors);
        assert_eq!(native.depth, cpu.depth);
        assert_eq!(native.stencil, cpu.stencil);
        assert_eq!(native.samples_passed, 32);
        assert_eq!(native.samples_passed, cpu.samples_passed);
        for (i, color) in native.colors[0].iter().enumerate() {
            assert_eq!(*color, if i % 4 < 2 { left } else { right });
        }
        assert_eq!(native.colors[1], vec![[1.; 4]; 16]);
    }
}

#[test]
fn native_null_sampler_is_opaque_black() {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let mut scene = quad_scene(PS_TEX, 1);
    scene.draw.pixel_constants.float[0] = [0.25, 0.25, 0., 1.];
    scene.draw.textures = vec![None];
    scene.draw.samplers = vec![Sampler::default()];
    check(&gpu, &scene, &[[0., 0., 0., 1.]], 16);
}

const PS_FOUR_TARGETS: &[u32] = &[
    0xffff0300, 0x02000001, 0x800f0800, 0xa0e40000, // mov oC0,c0
    0x02000001, 0x800f0801, 0xa0e40001, // mov oC1,c1
    0x02000001, 0x800f0802, 0xa0e40002, // mov oC2,c2
    0x02000001, 0x800f0803, 0xa0e40003, // mov oC3,c3
    0x02000001, 0x900f0800, 0xa0000004, // mov oDepth,c4.x
    0x0000ffff,
];

#[test]
fn native_four_mixed_targets_separate_alpha_back_stencil_and_depth_output() {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let mut scene = quad_scene(PS_FOUR_TARGETS, 4);
    scene.framebuffer.color_formats = vec![
        ColorFormat::Rgba8Unorm,
        ColorFormat::R32Float,
        ColorFormat::Rgba16Float,
        ColorFormat::Rgba8Unorm,
    ];
    for (target, initial) in scene.framebuffer.colors.iter_mut().zip([
        [0., 0., 1., 1.],
        [0.25, 0., 0., 1.],
        [0., 1., 0., 1.],
        [0., 0., 0., 1.],
    ]) {
        target.fill(initial);
    }
    scene.draw.pixel_constants.float[..5].copy_from_slice(&[
        [1., 0., 0., 0.5],
        [0.75, 0., 0., 0.5],
        [0., 0., 1., 0.5],
        [1., 1., 1., 0.25],
        [0.25, 0., 0., 0.],
    ]);
    // Reverse the original clockwise triangles. Only the CCW stencil
    // face writes the reference; the other face would erase stencil.
    scene.draw.indices = vec![0, 2, 1, 1, 2, 3];
    scene.draw.state.cull = Cull::None;
    scene.draw.state.stencil = Some(Stencil {
        reference: 9,
        front: StencilFace {
            pass: StencilOp::Zero,
            ..StencilFace::default()
        },
        back: StencilFace {
            pass: StencilOp::Replace,
            ..StencilFace::default()
        },
        ..Stencil::default()
    });
    scene.draw.state.blend = Some(Blend {
        color: BlendChannel {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha,
            op: BlendOp::Add,
        },
        alpha: Some(BlendChannel {
            src: BlendFactor::One,
            dst: BlendFactor::Zero,
            op: BlendOp::Add,
        }),
        factor: [1.; 4],
    });
    let half = 128. / 255.;
    let quarter = 64. / 255.;
    let expected = [
        [half, 0., half, half],
        [0.5, 0., 0., 1.],
        [0., 0.5, 0.5, 0.5],
        [quarter, quarter, quarter, quarter],
    ];
    let result = check(&gpu, &scene, &expected, 16);
    assert_eq!(result.stencil, vec![9; 16]);
    assert_eq!(result.depth, vec![4_194_304.0 / 16_777_215.0; 16]);
}

const PS_CUBE: &[u32] = &[
    0xffff0300, 0x0200001f, 0x98000000, 0xa00f0800, // dcl_cube s0
    0x0300005f, 0x800f0000, 0xa0e40000, 0xa0e40800, // texldl r0,c0,s0
    0x02000001, 0x800f0800, 0x80e40000, 0x0000ffff,
];

#[test]
fn native_cubemap_face_and_mip_sampling_with_d32_target() {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let mut scene = quad_scene(PS_CUBE, 1);
    scene.framebuffer.depth_format = DepthFormat::D32Float;
    let faces = [
        [1., 0., 0., 1.],
        [0., 1., 0., 1.],
        [0., 0., 1., 1.],
        [0., 1., 1., 1.],
        [1., 0., 1., 1.],
        [1., 1., 0., 1.],
    ];
    scene.draw.textures = vec![Some(Texture::Cube(std::array::from_fn(|face| {
        vec![
            Mip {
                width: 2,
                height: 2,
                pixels: vec![[0., 0., 0., 1.]; 4],
            },
            Mip {
                width: 1,
                height: 1,
                pixels: vec![faces[face]],
            },
        ]
    })))];
    scene.draw.samplers = vec![Sampler {
        mip: xenora_d3d9::raster::Filter::Point,
        ..Sampler::default()
    }];
    for (direction, expected) in [
        [1., 0., 0., 1.],
        [-1., 0., 0., 1.],
        [0., 1., 0., 1.],
        [0., -1., 0., 1.],
        [0., 0., 1., 1.],
        [0., 0., -1., 1.],
    ]
    .into_iter()
    .zip(faces)
    {
        scene.draw.pixel_constants.float[0] = direction;
        let result = check(&gpu, &scene, &[expected], 16);
        assert_eq!(result.depth, vec![0.5; 16]);
    }
}

const VS_TEX: &[u32] = &[
    0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, // dcl_position v0
    0x0200001f, 0x80000000, 0xe00f0000, // dcl_position o0
    0x0200001f, 0x8000000a, 0xe00f0001, // dcl_color o1
    0x0200001f, 0x90000000, 0xa00f0800, // dcl_2d s0
    0x0300005f, 0x800f0000, 0xa0e40000, 0xa0e40800, // texldl r0,c0,s0
    0x02000001, 0xe00f0001, 0x80e40000, // mov o1,r0
    0x02000001, 0xe00f0000, 0x90e40000, // mov o0,v0
    0x0000ffff,
];
const PS_CUBE_ADD_VERTEX: &[u32] = &[
    0xffff0300, 0x0200001f, 0x8000000a, 0x900f0000, // dcl_color v0
    0x0200001f, 0x98000000, 0xa00f0800, // dcl_cube s0
    0x0300005f, 0x800f0000, 0xa0e40000, 0xa0e40800, // texldl r0,c0,s0
    0x03000002, 0x800f0800, 0x80e40000, 0x90e40000, // add oC0,r0,v0
    0x0000ffff,
];

#[test]
fn native_vertex_and_pixel_sampler_zero_are_separate() {
    let gpu = NativeCompute::new().expect("native Apple GPU");
    let mut scene = quad_scene(PS_CUBE_ADD_VERTEX, 1);
    scene.draw.vertex = parse(VS_TEX).expect("vertex texture shader");
    scene.draw.vertex_constants.float[0] = [0.5, 0.5, 0., 0.];
    scene.draw.pixel_constants.float[0] = [1., 0., 0., 0.];
    // Vertex s0 is a red 2D image while pixel s0 is a cubemap with
    // blue on +X. Each stage has its own binding and sample coordinates.
    scene.draw.vertex_textures = vec![Some(Texture::D2(vec![Mip {
        width: 1,
        height: 1,
        pixels: vec![[1., 0., 0., 1.]],
    }]))];
    scene.draw.vertex_samplers = vec![Sampler::default()];
    scene.draw.textures = vec![Some(Texture::Cube(std::array::from_fn(|face| {
        vec![Mip {
            width: 1,
            height: 1,
            pixels: vec![if face == 0 {
                [0., 0., 1., 1.]
            } else {
                [0., 1., 0., 1.]
            }],
        }]
    })))];
    scene.draw.samplers = vec![Sampler::default()];
    check(&gpu, &scene, &[[1., 0., 1., 1.]], 16);

    // Unbinding only vertex s0 must leave the blue pixel cubemap visible.
    scene.draw.vertex_textures[0] = None;
    check(&gpu, &scene, &[[0., 0., 1., 1.]], 16);
}
