// SPDX-License-Identifier: GPL-3.0-or-later
//! Public SM5 texture/sampler declarations, independent slots and typed
//! explicit LOD sampling, compared with independently calculated pixels.
use xenora_dxbc::{
    container::Container,
    decode::Shader,
    dimensional_texture::{DimensionalTexture, TextureDimension, TextureLevel},
    interp::{
        AddressMode, AlphaBlend, BlendState, Compare, CullMode, DepthSampleTexture, Filter,
        GraphicsSampler, GraphicsSampling, GraphicsTexture, RasterInputs, RasterState,
        SamplerState, Texture, render_bound_mrt_slots,
    },
    msl::graphics_msl_bound,
};

const QUAD: [[f32; 4]; 6] = [
    [-1., 1., 0.25, 1.],
    [1., 1., 0.25, 1.],
    [-1., -1., 0.25, 1.],
    [1., 1., 0.25, 1.],
    [1., -1., 0.25, 1.],
    [-1., -1., 0.25, 1.],
];
const AUX: [[f32; 4]; 6] = [[0.; 4]; 6];
const INITIAL: [u8; 64] = [0; 64];

fn vertex() -> Shader {
    Container::parse(include_bytes!("../../../fixtures/dxbc/vertex.dxbc"))
        .unwrap()
        .shader()
        .unwrap()
}

fn constants(value: [f32; 4]) -> [u32; 8] {
    let mut cb = [0; 8];
    cb[4..].copy_from_slice(&value.map(f32::to_bits));
    cb
}

fn emit(words: &mut Vec<u32>, op: u32, operands: &[u32]) {
    words.push(op | (((operands.len() + 1) as u32) << 24));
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

fn mixed_pixel() -> Shader {
    let mut words = vec![0x0000_0050, 0];
    for slot in [2, 7] {
        emit(&mut words, 88 | (3 << 11), &[0x0010_70f2, slot, 0x5555]);
    }
    emit(&mut words, 90, &[0x0010_6000, 5]); // s5 regular
    emit(&mut words, 90 | (1 << 11), &[0x0010_6000, 1]); // s1 comparison
    emit(&mut words, 98 | (2 << 11), &[0x0010_10f2, 0]);
    emit(&mut words, 101, &[0x0010_20f2, 0]);
    emit(&mut words, 101, &[0x0010_20f2, 1]);
    emit(
        &mut words,
        72,
        &[
            0x0010_20f2,
            0,
            0x0010_1e46,
            0,
            0x0010_7e46,
            2,
            0x0010_6000,
            5,
            0x0000_4001,
            1.0f32.to_bits(),
        ],
    );
    emit(
        &mut words,
        71,
        &[
            0x0010_20f2,
            1,
            0x0010_1e46,
            0,
            0x0010_7006,
            7,
            0x0010_6000,
            1,
            0x0000_4001,
            0.5f32.to_bits(),
        ],
    );
    emit(&mut words, 62, &[]);
    decode(words)
}

fn dimension_pixel(dimension: u32, lod: f32) -> Shader {
    let mut words = vec![0x0000_0050, 0];
    emit(
        &mut words,
        88 | (dimension << 11),
        &[0x0010_70f2, 6, 0x5555],
    );
    emit(&mut words, 90, &[0x0010_6000, 3]);
    emit(&mut words, 98 | (2 << 11), &[0x0010_10f2, 0]);
    emit(&mut words, 101, &[0x0010_20f2, 0]);
    emit(
        &mut words,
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
            lod.to_bits(),
        ],
    );
    emit(&mut words, 62, &[]);
    decode(words)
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

fn sampler(filter: Filter, compare: Option<Compare>) -> GraphicsSampler {
    GraphicsSampler {
        state: SamplerState {
            filter,
            address_u: AddressMode::Clamp,
            address_v: AddressMode::Clamp,
        },
        mip_filter: Filter::Point,
        compare,
        address_w: AddressMode::Clamp,
        lod: Default::default(),
    }
}

fn inputs(cb: &[u32]) -> RasterInputs<'_> {
    RasterInputs {
        vertices: &QUAD,
        auxiliary: &AUX,
        vertex_cbv: cb,
        extent: [4, 4],
        color: &INITIAL,
        depth: None,
        texture: None,
    }
}

#[test]
fn mixed_ordinary_color_and_depth_comparison_slots() {
    let vs = vertex();
    let ps = mixed_pixel();
    let cb = constants([0.5, 0.5, 0., 1.]);
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    assert!(source.contains("texture2d<float> tex_2 [[texture(2)]]"));
    assert!(source.contains("depth2d<float> tex_7 [[texture(7)]]"));
    assert!(source.contains("sampler samp_5 [[sampler(5)]]"));
    assert!(source.contains("sampler samp_1 [[sampler(1)]]"));
    let base = Texture {
        width: 2,
        height: 2,
        rgba8: [255, 0, 0, 255].repeat(4),
    };
    let mips = [Texture {
        width: 1,
        height: 1,
        rgba8: vec![0, 255, 0, 255],
    }];
    let depth = [0.25f32, 0.75, 0.25, 0.75].map(f32::to_bits);
    let mut sampling = GraphicsSampling::default();
    sampling.textures[2] = Some(GraphicsTexture::Rgba8 {
        base: &base,
        mip_levels: &mips,
    });
    sampling.textures[7] = Some(GraphicsTexture::Depth32(DepthSampleTexture {
        width: 2,
        height: 2,
        words: &depth,
    }));
    sampling.samplers[5] = Some(sampler(Filter::Point, None));
    sampling.samplers[1] = Some(sampler(Filter::Linear, Some(Compare::LessEqual)));
    let state = state();
    let result = render_bound_mrt_slots(
        &vs,
        &ps,
        &inputs(&cb),
        &state,
        &[&INITIAL],
        &[state.blend],
        None,
        &sampling,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        result.colors,
        vec![[0, 255, 0, 255].repeat(16), vec![128; 64]]
    );
    let mut missing = sampling;
    missing.samplers[5] = None;
    assert!(
        render_bound_mrt_slots(
            &vs,
            &ps,
            &inputs(&cb),
            &state,
            &[&INITIAL],
            &[state.blend],
            None,
            &missing,
            None,
            None
        )
        .is_err()
    );
    let mut mixed = ps;
    let compare = mixed
        .instructions
        .iter_mut()
        .find(|ins| ins.opcode == 71)
        .unwrap();
    compare.operands[2].indices[0].immediate = Some(2);
    assert!(graphics_msl_bound(&vs, &mixed).is_err());
}

type DimensionalCase = (u32, DimensionalTexture, [f32; 4], f32, [u8; 4]);

fn dimensional_cases() -> Vec<DimensionalCase> {
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    vec![
        (
            2,
            DimensionalTexture {
                dimension: TextureDimension::One,
                levels: vec![
                    TextureLevel {
                        width: 2,
                        height: 1,
                        depth: 1,
                        rgba8: [red, red].concat(),
                    },
                    TextureLevel {
                        width: 1,
                        height: 1,
                        depth: 1,
                        rgba8: green.to_vec(),
                    },
                ],
            },
            [0.75, 0., 0., 1.],
            1.0,
            green,
        ),
        (
            8,
            DimensionalTexture {
                dimension: TextureDimension::TwoArray,
                levels: vec![TextureLevel {
                    width: 1,
                    height: 1,
                    depth: 3,
                    rgba8: [red, green, blue].concat(),
                }],
            },
            [0.5, 0.5, 1.5, 1.],
            0.0,
            blue,
        ),
        (
            6,
            DimensionalTexture {
                dimension: TextureDimension::Cube,
                levels: vec![TextureLevel {
                    width: 1,
                    height: 1,
                    depth: 6,
                    rgba8: [red, green, blue, red, red, red].concat(),
                }],
            },
            [-1., 0., 0., 1.],
            0.0,
            green,
        ),
        (
            5,
            DimensionalTexture {
                dimension: TextureDimension::Three,
                levels: vec![TextureLevel {
                    width: 1,
                    height: 1,
                    depth: 2,
                    rgba8: [red, blue].concat(),
                }],
            },
            [0.5, 0.5, 0.75, 1.],
            0.0,
            blue,
        ),
    ]
}

#[test]
fn typed_explicit_level_sampling_and_texture_mismatch() {
    let vs = vertex();
    let state = state();
    for (dimension, texture, coordinate, lod, expected) in dimensional_cases() {
        let ps = dimension_pixel(dimension, lod);
        let cb = constants(coordinate);
        let mut sampling = GraphicsSampling::default();
        sampling.textures[6] = Some(GraphicsTexture::Dimensional(&texture));
        sampling.samplers[3] = Some(sampler(Filter::Point, None));
        let image = render_bound_mrt_slots(
            &vs,
            &ps,
            &inputs(&cb),
            &state,
            &[],
            &[],
            None,
            &sampling,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            image.colors[0],
            expected.repeat(16),
            "dimension {dimension}"
        );
        assert!(graphics_msl_bound(&vs, &ps).is_ok());
        let wrong = Texture {
            width: 1,
            height: 1,
            rgba8: vec![0; 4],
        };
        sampling.textures[6] = Some(GraphicsTexture::Rgba8 {
            base: &wrong,
            mip_levels: &[],
        });
        assert!(
            render_bound_mrt_slots(
                &vs,
                &ps,
                &inputs(&cb),
                &state,
                &[],
                &[],
                None,
                &sampling,
                None,
                None
            )
            .is_err()
        );
    }
}

#[cfg(feature = "gpu-tests")]
fn native_pass() -> xenora_metal::dxbc::RasterPassState {
    use xenora_metal::{DxbcCullMode, dxbc};
    dxbc::RasterPassState {
        viewport: [0., 0., 4., 4., 0., 1.],
        scissor: None,
        cull: DxbcCullMode::None,
        front_counter_clockwise: false,
        depth_compare: None,
        depth_write: false,
        stencil: None,
        sampler: xenora_texture::SamplerDesc::nearest_clamp(),
        writes_depth: false,
        depth_bias: None,
        count_visibility: false,
    }
}

#[cfg(feature = "gpu-tests")]
fn native_sampler(
    filter: Filter,
    comparison: Option<xenora_metal::DepthCompare>,
) -> xenora_metal::dxbc::GraphicsSamplerInput {
    use xenora_texture::{AddressMode, FilterMode, SamplerDesc};
    let mode = match filter {
        Filter::Point => FilterMode::Nearest,
        Filter::Linear => FilterMode::Linear,
    };
    xenora_metal::dxbc::GraphicsSamplerInput {
        desc: SamplerDesc {
            min_filter: mode,
            mag_filter: mode,
            ..SamplerDesc::nearest_clamp()
        },
        comparison,
        address_w: AddressMode::ClampToEdge,
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_mixed_texture_and_comparison_slots() {
    use xenora_metal::{ColorWriteMask, DepthCompare, NativeCompute, dxbc as metal};
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = vertex();
    let ps = mixed_pixel();
    let cb = constants([0.5, 0.5, 0., 1.]);
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    let base = [255, 0, 0, 255].repeat(4);
    let mip = [0, 255, 0, 255];
    let levels = [base.as_slice(), mip.as_slice()];
    let depth = [0.25f32, 0.75, 0.25, 0.75].map(f32::to_bits);
    let mut textures = [None; 8];
    textures[2] = Some(metal::GraphicsTextureInput::Rgba8(metal::TextureMipInput {
        width: 2,
        height: 2,
        levels: &levels,
    }));
    textures[7] = Some(metal::GraphicsTextureInput::Depth32(
        metal::DepthSampleInput {
            width: 2,
            height: 2,
            words: &depth,
        },
    ));
    let mut samplers = [None; 8];
    samplers[5] = Some(native_sampler(Filter::Point, None));
    samplers[1] = Some(native_sampler(
        Filter::Linear,
        Some(DepthCompare::LessEqual),
    ));
    let sampling = metal::GraphicsSamplingInput {
        extra_vertex_registers: &[],
        textures,
        samplers,
        vertex_constants: [&[]; 8],
        pixel_constants: [&[]; 8],
    };
    let colors = [metal::ColorInput {
        rgba8: &INITIAL,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }; 2];
    let result = metal::render_pass_bound_slots(
        &gpu,
        &source,
        metal::RasterPassInputs {
            instance_count: 1,
            vertices: &QUAD,
            auxiliary: &AUX,
            vertex_cbv: &cb,
            extent: [4, 4],
            colors: &colors,
            depth: None,
            texture: None,
        },
        native_pass(),
        &sampling,
        None,
    )
    .unwrap();
    assert_eq!(
        result.colors,
        vec![[0, 255, 0, 255].repeat(16), vec![128; 64]]
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_dimensional_texture_slots() {
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = vertex();
    let colors = [metal::ColorInput {
        rgba8: &INITIAL,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    for (dimension, texture, coordinate, lod, expected) in dimensional_cases() {
        let ps = dimension_pixel(dimension, lod);
        let cb = constants(coordinate);
        let native_dimension = match texture.dimension {
            TextureDimension::One => metal::TextureDimension::One,
            TextureDimension::Two => metal::TextureDimension::Two,
            TextureDimension::TwoArray => metal::TextureDimension::TwoArray,
            TextureDimension::Cube => metal::TextureDimension::Cube,
            TextureDimension::Three => metal::TextureDimension::Three,
        };
        let levels: Vec<_> = texture
            .levels
            .iter()
            .map(|level| metal::TextureLevelInput {
                width: level.width,
                height: level.height,
                depth: level.depth,
                rgba8: &level.rgba8,
            })
            .collect();
        let mut textures = [None; 8];
        textures[6] = Some(metal::GraphicsTextureInput::Dimensional(
            metal::DimensionalTextureInput {
                dimension: native_dimension,
                levels: &levels,
            },
        ));
        let mut samplers = [None; 8];
        samplers[3] = Some(native_sampler(Filter::Point, None));
        let sampling = metal::GraphicsSamplingInput {
            extra_vertex_registers: &[],
            textures,
            samplers,
            vertex_constants: [&[]; 8],
            pixel_constants: [&[]; 8],
        };
        let source = graphics_msl_bound(&vs, &ps).unwrap();
        let result = metal::render_pass_bound_slots(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &QUAD,
                auxiliary: &AUX,
                vertex_cbv: &cb,
                extent: [4, 4],
                colors: &colors,
                depth: None,
                texture: None,
            },
            native_pass(),
            &sampling,
            None,
        )
        .unwrap();
        assert_eq!(
            result.colors[0],
            expected.repeat(16),
            "dimension {dimension}"
        );
    }
}

fn hdr_pixel() -> Shader {
    let mut words = vec![0x0000_0050, 0];
    for slot in 0..4 {
        emit(&mut words, 101, &[0x0010_20f2, slot]);
    }
    for (slot, color) in [
        [2.0f32, -2.0, 4.0, 0.5],
        [1., 2., 4., 1.],
        [-2., 0., 0., 1.],
        [0.25, 0., 0., 1.],
    ]
    .into_iter()
    .enumerate()
    {
        let mut operands = vec![0x0010_20f2, slot as u32, 0x0000_40f2];
        operands.extend(color.map(f32::to_bits));
        emit(&mut words, 54, &operands);
    }
    emit(&mut words, 62, &[]);
    decode(words)
}

fn hdr_initial() -> [Vec<u8>; 4] {
    [
        [0u8, 0x44, 0, 0x40, 0, 0, 0, 0x3c].repeat(16), // half [4,2,0,1]
        vec![0; 64],
        vec![0; 64],
        vec![0; 16],
    ]
}

fn hdr_expected() -> Vec<Vec<u8>> {
    vec![
        [0u8, 0x42, 0, 0x40, 0, 0x40, 0, 0x38].repeat(16), // blend [3,2,2,.5], G preserved
        (0x3c0u32 | (0x400 << 11) | (0x220 << 22))
            .to_le_bytes()
            .repeat(16),
        (-2.0f32).to_le_bytes().repeat(16),
        vec![64; 16],
    ]
}

#[test]
fn formatted_mrt_packed_bytes_and_independent_blend() {
    use xenora_dxbc::{
        color_format::ColorFormat,
        interp::{FormattedColor, render_bound_formatted},
    };
    let vs = vertex();
    let ps = hdr_pixel();
    let cb = constants([0.0; 4]);
    let state = state();
    let initial = hdr_initial();
    let formats = [
        ColorFormat::Rgba16Float,
        ColorFormat::R11G11B10Float,
        ColorFormat::R32Float,
        ColorFormat::R8Unorm,
    ];
    let colors: [FormattedColor; 4] = std::array::from_fn(|slot| FormattedColor {
        format: formats[slot],
        bytes: &initial[slot],
        blend: if slot == 0 {
            BlendState {
                enabled: true,
                write_mask: 13,
                alpha: AlphaBlend::OneZero,
            }
        } else {
            state.blend
        },
    });
    let inputs = RasterInputs {
        color: &[],
        ..inputs(&cb)
    };
    let result = render_bound_formatted(
        &vs,
        &ps,
        &inputs,
        &state,
        &colors,
        None,
        &GraphicsSampling::default(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(result.colors, hdr_expected());
    let mut bad = colors;
    bad[0].bytes = &initial[0][..127];
    assert!(
        render_bound_formatted(
            &vs,
            &ps,
            &inputs,
            &state,
            &bad,
            None,
            &GraphicsSampling::default(),
            None,
            None
        )
        .is_err()
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_formatted_mrt_packed_bytes_and_blend() {
    use xenora_metal::{
        BlendFactor, BlendOperation, BlendState as NativeBlend, ColorWriteMask, NativeCompute,
        dxbc as metal,
    };
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = vertex();
    let ps = hdr_pixel();
    let cb = constants([0.0; 4]);
    let initial = hdr_initial();
    let formats = [
        metal::ColorFormat::Rgba16Float,
        metal::ColorFormat::R11G11B10Float,
        metal::ColorFormat::R32Float,
        metal::ColorFormat::R8Unorm,
    ];
    let colors: [metal::FormattedColorInput; 4] =
        std::array::from_fn(|slot| metal::FormattedColorInput {
            format: formats[slot],
            bytes: &initial[slot],
            blend: (slot == 0).then_some(NativeBlend {
                source_rgb: BlendFactor::SourceAlpha,
                destination_rgb: BlendFactor::OneMinusSourceAlpha,
                rgb_operation: BlendOperation::Add,
                source_alpha: BlendFactor::One,
                destination_alpha: BlendFactor::Zero,
                alpha_operation: BlendOperation::Add,
            }),
            write_mask: if slot == 0 {
                ColorWriteMask {
                    red: true,
                    green: false,
                    blue: true,
                    alpha: true,
                }
            } else {
                ColorWriteMask::ALL
            },
        });
    let sampling = metal::GraphicsSamplingInput {
        extra_vertex_registers: &[],
        textures: [None; 8],
        samplers: [None; 8],
        vertex_constants: [&[]; 8],
        pixel_constants: [&[]; 8],
    };
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    let result = metal::render_pass_bound_formatted(
        &gpu,
        &source,
        metal::RasterPassInputs {
            instance_count: 1,
            vertices: &QUAD,
            auxiliary: &AUX,
            vertex_cbv: &cb,
            extent: [4, 4],
            colors: &[],
            depth: None,
            texture: None,
        },
        native_pass(),
        &colors,
        &sampling,
        None,
    )
    .unwrap();
    assert_eq!(result.colors, hdr_expected());
}

fn gradient_pixel(op: u16) -> Shader {
    use xenora_dxbc::decode::ComponentSelection;
    let mut shader = dimension_pixel(3, 1.0);
    shader.instructions[2].controls = 4 << 11; // affine noperspective coordinates
    let sample = &mut shader.instructions[4];
    sample.opcode = op;
    if op == 73 {
        sample.operands[4].components = ComponentSelection::Mask(15);
        sample.operands[4].immediate = [0.5f32, 0., 0., 0.].map(f32::to_bits).to_vec();
        let mut dy = sample.operands[4].clone();
        dy.immediate = [0., 0.5f32, 0., 0.].map(f32::to_bits).to_vec();
        sample.operands.push(dy);
    } else if op == 69 {
        sample.operands.pop();
    }
    shader
}

fn gradient_constants(op: u16) -> [u32; 8] {
    // v0 maps clip x,y to UV; width=4, screen=4. For implicit
    // sample the .5 derivative gives rho=2, level 1. For sample_b,
    // .25 derivative gives rho=1 then bias 1 selects level 1.
    let scale = if op == 69 { 1.0f32 } else { 0.5f32 };
    [scale, -scale, 0., 0., scale, scale, 0., 1.].map(f32::to_bits)
}

fn gather_pixel() -> Shader {
    let mut words = vec![0x0000_0050, 0];
    emit(&mut words, 88 | (3 << 11), &[0x0010_70f2, 6, 0x5555]);
    emit(&mut words, 90, &[0x0010_6000, 3]);
    emit(&mut words, 98 | (2 << 11), &[0x0010_10f2, 0]);
    emit(&mut words, 101, &[0x0010_20f2, 0]);
    // Selected source channel B (sampler select z), swizzle gather
    // values identity to preserve the four public footprint locations.
    emit(
        &mut words,
        109,
        &[
            0x0010_20f2,
            0,
            0x0010_1e46,
            0,
            0x0010_7e46,
            6,
            0x0010_602a,
            3,
        ],
    );
    emit(&mut words, 62, &[]);
    decode(words)
}

fn resinfo_pixel(control: u32, mip: u32) -> Shader {
    let mut words = vec![0x0000_0050, 0];
    emit(&mut words, 88 | (3 << 11), &[0x0010_70f2, 6, 0x5555]);
    emit(&mut words, 101, &[0x0010_20f2, 0]);
    emit(&mut words, 104, &[1]);
    emit(
        &mut words,
        61 | control,
        &[0x0010_00f2, 0, 0x0000_4001, mip, 0x0010_7e46, 6],
    );
    if control == 0x1000 {
        emit(&mut words, 86, &[0x0010_00f2, 0, 0x0010_0e46, 0]);
    }
    let scale = if control == 0x800 {
        [1.0f32, 1.0, 1.0, 0.25]
    } else {
        [0.25f32; 4]
    };
    let mut operands = vec![0x0010_20f2, 0, 0x0010_0e46, 0, 0x0000_40f2];
    operands.extend(scale.map(f32::to_bits));
    emit(&mut words, 56, &operands);
    emit(&mut words, 62, &[]);
    decode(words)
}

type AdvancedSampleCase = (Shader, [u32; 8], Texture, Vec<Texture>, bool, [u8; 4]);

fn advanced_cases() -> Vec<AdvancedSampleCase> {
    let base = Texture {
        width: 4,
        height: 4,
        rgba8: [255, 0, 0, 255].repeat(16),
    };
    let mips = vec![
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
    let mut cases = Vec::new();
    for op in [69, 73, 74] {
        cases.push((
            gradient_pixel(op),
            gradient_constants(op),
            base.clone(),
            mips.clone(),
            true,
            [0, 255, 0, 255],
        ));
    }
    for (control, mip, expected) in [
        (0, 1, [128, 128, 0, 191]),
        (0x800, 1, [128, 128, 0, 191]),
        (0x1000, 1, [128, 128, 0, 191]),
        (0x1000, 9, [0, 0, 0, 191]),
    ] {
        cases.push((
            resinfo_pixel(control, mip),
            constants([0.; 4]),
            base.clone(),
            mips.clone(),
            false,
            expected,
        ));
    }
    let gather = Texture {
        width: 2,
        height: 2,
        rgba8: [0u8, 64, 128, 255]
            .into_iter()
            .flat_map(|blue| [0, 0, blue, 255])
            .collect(),
    };
    cases.push((
        gather_pixel(),
        constants([0.5, 0.5, 0., 1.]),
        gather,
        vec![],
        true,
        [128, 255, 64, 0],
    ));
    cases
}

#[test]
fn gradients_gather_and_resource_queries() {
    let vs = vertex();
    let state = state();
    for (index, (ps, cb, base, mips, needs_sampler, expected)) in
        advanced_cases().into_iter().enumerate()
    {
        let mut sampling = GraphicsSampling::default();
        sampling.textures[6] = Some(GraphicsTexture::Rgba8 {
            base: &base,
            mip_levels: &mips,
        });
        if needs_sampler {
            sampling.samplers[3] = Some(sampler(Filter::Point, None));
        }
        let result = render_bound_mrt_slots(
            &vs,
            &ps,
            &inputs(&cb),
            &state,
            &[],
            &[],
            None,
            &sampling,
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.colors[0], expected.repeat(16), "case {index}");
        assert!(graphics_msl_bound(&vs, &ps).is_ok());
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_gradients_gather_and_resource_queries() {
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = vertex();
    let colors = [metal::ColorInput {
        rgba8: &INITIAL,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    for (index, (ps, cb, base, mips, needs_sampler, expected)) in
        advanced_cases().into_iter().enumerate()
    {
        let levels: Vec<_> = std::iter::once(base.rgba8.as_slice())
            .chain(mips.iter().map(|texture| texture.rgba8.as_slice()))
            .collect();
        let mut textures = [None; 8];
        textures[6] = Some(metal::GraphicsTextureInput::Rgba8(metal::TextureMipInput {
            width: base.width,
            height: base.height,
            levels: &levels,
        }));
        let mut samplers = [None; 8];
        if needs_sampler {
            samplers[3] = Some(native_sampler(Filter::Point, None));
        }
        let sampling = metal::GraphicsSamplingInput {
            extra_vertex_registers: &[],
            textures,
            samplers,
            vertex_constants: [&[]; 8],
            pixel_constants: [&[]; 8],
        };
        let source = graphics_msl_bound(&vs, &ps).unwrap();
        let result = metal::render_pass_bound_slots(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &QUAD,
                auxiliary: &AUX,
                vertex_cbv: &cb,
                extent: [4, 4],
                colors: &colors,
                depth: None,
                texture: None,
            },
            native_pass(),
            &sampling,
            None,
        )
        .unwrap();
        assert_eq!(result.colors[0], expected.repeat(16), "case {index}");
    }
}

fn formatted_texture_cases() -> Vec<(
    xenora_dxbc::dimensional_texture::FormattedTexture,
    f32,
    Filter,
    [u8; 8],
)> {
    use xenora_dxbc::{
        color_format::ColorFormat,
        dimensional_texture::{FormattedTexture, FormattedTextureLevel},
    };
    vec![
        (
            FormattedTexture {
                format: ColorFormat::Rgba16Float,
                levels: vec![
                    FormattedTextureLevel {
                        width: 2,
                        height: 2,
                        bytes: [0u8, 0x44, 0, 0xc4, 0, 0x40, 0, 0x3c].repeat(4),
                    },
                    FormattedTextureLevel {
                        width: 1,
                        height: 1,
                        bytes: vec![0, 0x40, 0, 0, 0, 0, 0, 0x3c],
                    },
                ],
            },
            0.5,
            Filter::Linear,
            [0, 0x42, 0, 0xc0, 0, 0x3c, 0, 0x3c], // [3,-2,1,1]
        ),
        (
            FormattedTexture {
                format: ColorFormat::Rgba32Float,
                levels: vec![FormattedTextureLevel {
                    width: 1,
                    height: 1,
                    bytes: [-1.0f32, 0.5, 0.0, 1.0]
                        .into_iter()
                        .flat_map(f32::to_le_bytes)
                        .collect(),
                }],
            },
            0.0,
            Filter::Point,
            [0, 0xbc, 0, 0x38, 0, 0, 0, 0x3c],
        ),
        (
            FormattedTexture {
                format: ColorFormat::R32Float,
                levels: vec![FormattedTextureLevel {
                    width: 1,
                    height: 1,
                    bytes: (-2.0f32).to_le_bytes().to_vec(),
                }],
            },
            0.0,
            Filter::Point,
            [0, 0xc0, 0, 0, 0, 0, 0, 0x3c],
        ),
        (
            FormattedTexture {
                format: ColorFormat::R11G11B10Float,
                levels: vec![FormattedTextureLevel {
                    width: 1,
                    height: 1,
                    bytes: (0x3c0u32 | (0x400 << 11) | (0x220 << 22))
                        .to_le_bytes()
                        .to_vec(),
                }],
            },
            0.0,
            Filter::Point,
            [0, 0x3c, 0, 0x40, 0, 0x44, 0, 0x3c],
        ),
        (
            FormattedTexture {
                format: ColorFormat::R8Unorm,
                levels: vec![FormattedTextureLevel {
                    width: 1,
                    height: 1,
                    bytes: vec![255],
                }],
            },
            0.0,
            Filter::Point,
            [0, 0x3c, 0, 0, 0, 0, 0, 0x3c],
        ),
    ]
}

#[test]
fn formatted_texture_sampling_preserves_hdr_and_missing_channels() {
    use xenora_dxbc::{
        color_format::ColorFormat,
        interp::{FormattedColor, render_bound_formatted},
    };
    let vs = vertex();
    let cb = constants([0.5, 0.5, 0., 1.]);
    let state = state();
    let initial = vec![0; 128];
    let inputs = RasterInputs {
        color: &[],
        ..inputs(&cb)
    };
    let colors = [FormattedColor {
        format: ColorFormat::Rgba16Float,
        bytes: &initial,
        blend: state.blend,
    }];
    for (texture, lod, mip_filter, expected) in formatted_texture_cases() {
        let ps = dimension_pixel(3, lod);
        let mut sampling = GraphicsSampling::default();
        sampling.textures[6] = Some(GraphicsTexture::Formatted(&texture));
        sampling.samplers[3] = Some(GraphicsSampler {
            mip_filter,
            ..sampler(Filter::Point, None)
        });
        let result = render_bound_formatted(
            &vs, &ps, &inputs, &state, &colors, None, &sampling, None, None,
        )
        .unwrap();
        assert_eq!(
            result.colors[0],
            expected.repeat(16),
            "format {:?}",
            texture.format
        );
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_formatted_texture_sampling() {
    use xenora_dxbc::color_format::ColorFormat;
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    use xenora_texture::FilterMode;
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = vertex();
    let cb = constants([0.5, 0.5, 0., 1.]);
    let initial = vec![0; 128];
    let colors = [metal::FormattedColorInput {
        format: metal::ColorFormat::Rgba16Float,
        bytes: &initial,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    for (texture, lod, mip_filter, expected) in formatted_texture_cases() {
        let ps = dimension_pixel(3, lod);
        let format = match texture.format {
            ColorFormat::Rgba8 => metal::ColorFormat::Rgba8,
            ColorFormat::Rgba32Float => metal::ColorFormat::Rgba32Float,
            ColorFormat::Rgba16Float => metal::ColorFormat::Rgba16Float,
            ColorFormat::R11G11B10Float => metal::ColorFormat::R11G11B10Float,
            ColorFormat::R32Float => metal::ColorFormat::R32Float,
            ColorFormat::R8Unorm => metal::ColorFormat::R8Unorm,
        };
        let levels: Vec<_> = texture
            .levels
            .iter()
            .map(|level| metal::FormattedTextureLevelInput {
                width: level.width,
                height: level.height,
                bytes: &level.bytes,
            })
            .collect();
        let mut textures = [None; 8];
        textures[6] = Some(metal::GraphicsTextureInput::Formatted(
            metal::FormattedTextureInput {
                format,
                levels: &levels,
            },
        ));
        let mut samplers = [None; 8];
        let mut sampler = native_sampler(Filter::Point, None);
        sampler.desc.mip_filter = match mip_filter {
            Filter::Point => FilterMode::Nearest,
            Filter::Linear => FilterMode::Linear,
        };
        samplers[3] = Some(sampler);
        let sampling = metal::GraphicsSamplingInput {
            extra_vertex_registers: &[],
            textures,
            samplers,
            vertex_constants: [&[]; 8],
            pixel_constants: [&[]; 8],
        };
        let source = graphics_msl_bound(&vs, &ps).unwrap();
        let result = metal::render_pass_bound_formatted(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &QUAD,
                auxiliary: &AUX,
                vertex_cbv: &cb,
                extent: [4, 4],
                colors: &[],
                depth: None,
                texture: None,
            },
            native_pass(),
            &colors,
            &sampling,
            None,
        )
        .unwrap();
        assert_eq!(
            result.colors[0],
            expected.repeat(16),
            "format {:?}",
            texture.format
        );
    }
}

fn graphics_constant_shaders() -> (Shader, Shader) {
    let mut vs = vec![0x0001_0050, 0];
    emit(&mut vs, 89, &[0x0020_80f2, 1, 1]);
    emit(&mut vs, 89, &[0x0020_80f2, 7, 2]);
    emit(&mut vs, 95, &[0x0010_10f2, 0]);
    emit(&mut vs, 103, &[0x0010_20f2, 0, 1]);
    emit(&mut vs, 101, &[0x0010_20f2, 1]);
    emit(&mut vs, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    emit(
        &mut vs,
        0,
        &[0x0010_20f2, 1, 0x0020_8e46, 1, 0, 0x0020_8e46, 7, 1],
    );
    emit(&mut vs, 62, &[]);
    let mut ps = vec![0x0000_0050, 0];
    emit(&mut ps, 89, &[0x0020_80f2, 2, 1]);
    emit(&mut ps, 89, &[0x0020_80f2, 7, 1]);
    emit(&mut ps, 98 | (2 << 11), &[0x0010_10f2, 0]);
    emit(&mut ps, 101, &[0x0010_20f2, 0]);
    emit(
        &mut ps,
        0,
        &[0x0010_20f2, 0, 0x0010_1e46, 0, 0x0020_8e46, 2, 0],
    );
    emit(
        &mut ps,
        56,
        &[0x0010_20f2, 0, 0x0010_2e46, 0, 0x0020_8e46, 7, 0],
    );
    emit(&mut ps, 62, &[]);
    (decode(vs), decode(ps))
}

fn graphics_constant_words() -> ([[u32; 8]; 2], [[u32; 4]; 2]) {
    (
        [
            [0.125f32, 0.25, 0.5, 0.5, 0., 0., 0., 0.].map(f32::to_bits),
            [9.0f32, 9., 9., 9., 0.125, 0., 0., 0.25].map(f32::to_bits),
        ],
        [
            [0.25f32, 0., 0., 0.25].map(f32::to_bits),
            [1.0f32, 2., 0.5, 1.].map(f32::to_bits),
        ],
    )
}

#[test]
fn vertex_and_pixel_constant_slots_are_independent() {
    let (vs, ps) = graphics_constant_shaders();
    let (vertex, pixel) = graphics_constant_words();
    let mut sampling = GraphicsSampling::default();
    sampling.vertex_constants[1] = &vertex[0][..4];
    sampling.vertex_constants[7] = &vertex[1];
    sampling.pixel_constants[2] = &pixel[0];
    sampling.pixel_constants[7] = &pixel[1];
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    assert!(source.contains("cb_1 [[buffer(10)]]"));
    assert!(source.contains("cb_7 [[buffer(16)]]"));
    assert!(source.contains("cb_2 [[buffer(12)]]"));
    assert!(source.contains("cb_7 [[buffer(17)]]"));
    assert!(xenora_dxbc::msl::graphics_msl(&vs, &ps).is_err());
    let result = render_bound_mrt_slots(
        &vs,
        &ps,
        &inputs(&[]),
        &state(),
        &[],
        &[],
        None,
        &sampling,
        None,
        None,
    )
    .unwrap();
    assert_eq!(result.colors[0], [128, 128, 64, 255].repeat(16));
    sampling.vertex_constants[7] = &vertex[1][..4];
    assert!(
        render_bound_mrt_slots(
            &vs,
            &ps,
            &inputs(&[]),
            &state(),
            &[],
            &[],
            None,
            &sampling,
            None,
            None
        )
        .is_err()
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_vertex_and_pixel_constant_slots() {
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    let gpu = NativeCompute::new().expect("native Metal device");
    let (vs, ps) = graphics_constant_shaders();
    let (vertex, pixel) = graphics_constant_words();
    let mut vertex_constants: [&[u32]; 8] = [&[]; 8];
    let mut pixel_constants: [&[u32]; 8] = [&[]; 8];
    vertex_constants[1] = &vertex[0][..4];
    vertex_constants[7] = &vertex[1];
    pixel_constants[2] = &pixel[0];
    pixel_constants[7] = &pixel[1];
    let sampling = metal::GraphicsSamplingInput {
        extra_vertex_registers: &[],
        textures: [None; 8],
        samplers: [None; 8],
        vertex_constants,
        pixel_constants,
    };
    let colors = [metal::ColorInput {
        rgba8: &INITIAL,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    let actual = metal::render_pass_bound_slots(
        &gpu,
        &source,
        metal::RasterPassInputs {
            vertices: &QUAD,
            auxiliary: &AUX,
            vertex_cbv: &[],
            extent: [4, 4],
            instance_count: 1,
            colors: &colors,
            depth: None,
            texture: None,
        },
        native_pass(),
        &sampling,
        None,
    )
    .unwrap();
    assert_eq!(actual.colors[0], [128, 128, 64, 255].repeat(16));
}

fn extended_register_shaders() -> (Shader, Shader) {
    let mut vertex = vec![0x0001_0050, 0];
    for register in 0..8 {
        emit(&mut vertex, 95, &[0x0010_10f2, register]);
    }
    emit(&mut vertex, 103, &[0x0010_20f2, 0, 1]);
    for register in 1..9 {
        emit(&mut vertex, 101, &[0x0010_20f2, register]);
    }
    emit(&mut vertex, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    for register in 0..8 {
        emit(
            &mut vertex,
            54,
            &[
                0x0010_20f2,
                register + 1,
                0x0010_1e46,
                if register == 6 {
                    0
                } else if register == 7 {
                    7
                } else {
                    register + 1
                },
            ],
        );
    }
    emit(&mut vertex, 62, &[]);
    let mut pixel = vec![0x0000_0050, 0];
    for (register, mode) in [
        (0, 2),
        (1, 1),
        (2, 4),
        (3, 2),
        (4, 1),
        (5, 4),
        (6, 2),
        (7, 1),
    ] {
        emit(&mut pixel, 98 | (mode << 11), &[0x0010_10f2, register]);
    }
    emit(&mut pixel, 99, &[0x0010_1012, 8, 9]);
    for target in 0..4 {
        emit(&mut pixel, 101, &[0x0010_20f2, target]);
    }
    for (target, register) in [(0, 0), (1, 1), (2, 5)] {
        emit(
            &mut pixel,
            54,
            &[0x0010_20f2, target, 0x0010_1e46, register],
        );
    }
    emit(
        &mut pixel,
        55,
        &[
            0x0010_20f2,
            3,
            0x0010_1006,
            8,
            0x0010_1e46,
            7,
            0x0010_1e46,
            0,
        ],
    );
    emit(&mut pixel, 62, &[]);
    (decode(vertex), decode(pixel))
}

const EXTENDED_REGISTERS: [[[f32; 4]; 6]; 6] = [[
    [0., 1., 0., 1.],
    [0.; 4],
    [0.; 4],
    [0.; 4],
    [0., 0., 1., 1.],
    [1.; 4],
]; 6];
const EXTENDED_AUX: [[f32; 4]; 6] = [[1., 0., 0., 1.]; 6];

fn extended_expected() -> Vec<Vec<u8>> {
    [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255; 4],
    ]
    .map(|color| color.repeat(16))
    .to_vec()
}

#[test]
fn extended_vertex_and_varying_registers() {
    let (vs, ps) = extended_register_shaders();
    let mut inputs = inputs(&[]);
    inputs.auxiliary = &EXTENDED_AUX;
    let colors = [&INITIAL[..]; 3];
    let blends = [state().blend; 3];
    let sampling = GraphicsSampling {
        extra_vertex_registers: &EXTENDED_REGISTERS,
        ..GraphicsSampling::default()
    };
    let rendered = render_bound_mrt_slots(
        &vs,
        &ps,
        &inputs,
        &state(),
        &colors,
        &blends,
        None,
        &sampling,
        None,
        None,
    )
    .unwrap();
    assert_eq!(rendered.colors, extended_expected());
    let mut back_state = state();
    back_state.front_counter_clockwise = true;
    let rendered = render_bound_mrt_slots(
        &vs,
        &ps,
        &inputs,
        &back_state,
        &colors,
        &blends,
        None,
        &sampling,
        None,
        None,
    )
    .unwrap();
    let mut expected = extended_expected();
    expected[3] = expected[0].clone();
    assert_eq!(rendered.colors, expected);

    assert!(
        render_bound_mrt_slots(
            &vs,
            &ps,
            &inputs,
            &state(),
            &colors,
            &blends,
            None,
            &GraphicsSampling::default(),
            None,
            None
        )
        .is_err()
    );
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    assert!(source.contains("varying_7 [[flat]]"));
    assert!(source.contains("v[8] = uint4(front"));
    assert!(source.contains("varying_5 [[center_no_perspective]]"));
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_extended_vertex_and_varying_registers() {
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    let gpu = NativeCompute::new().expect("native Metal device");
    let (vs, ps) = extended_register_shaders();
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    let colors = [metal::ColorInput {
        rgba8: &INITIAL,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }; 4];
    let sampling = metal::GraphicsSamplingInput {
        extra_vertex_registers: &EXTENDED_REGISTERS,
        textures: [None; 8],
        samplers: [None; 8],
        vertex_constants: [&[]; 8],
        pixel_constants: [&[]; 8],
    };
    let result = metal::render_pass_bound_slots(
        &gpu,
        &source,
        metal::RasterPassInputs {
            instance_count: 1,
            vertices: &QUAD,
            auxiliary: &EXTENDED_AUX,
            vertex_cbv: &[],
            extent: [4, 4],
            colors: &colors,
            depth: None,
            texture: None,
        },
        native_pass(),
        &sampling,
        None,
    )
    .unwrap();
    assert_eq!(result.colors, extended_expected());
}

fn sampler_lod_cases() -> Vec<(Shader, [u32; 8], xenora_dxbc::interp::SamplerLod, [u8; 4])> {
    use xenora_dxbc::interp::SamplerLod;
    let explicit = |level| dimension_pixel(3, level);
    let cb = constants([0.5, 0.5, 0.0, 1.0]);
    let bias = SamplerLod {
        bias: 1.0,
        ..Default::default()
    };
    let min = SamplerLod {
        minimum: 2.0,
        ..Default::default()
    };
    let max = SamplerLod {
        maximum: 0.0,
        ..Default::default()
    };
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let red = [255, 0, 0, 255];
    let mut cases = vec![
        (explicit(0.0), cb, bias, green),
        (explicit(0.0), cb, min, blue),
        (explicit(2.0), cb, max, red),
    ];
    for opcode in [69, 73, 74] {
        cases.push((
            gradient_pixel(opcode),
            gradient_constants(opcode),
            bias,
            blue,
        ));
        cases.push((gradient_pixel(opcode), gradient_constants(opcode), max, red));
    }
    cases
}

#[test]
fn sampler_lod_bias_and_clamps() {
    use xenora_dxbc::interp::Texture;
    let vs = vertex();
    let state = state();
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
    for (index, (ps, cb, lod, expected)) in sampler_lod_cases().into_iter().enumerate() {
        let mut sampling = GraphicsSampling::default();
        sampling.textures[6] = Some(GraphicsTexture::Rgba8 {
            base: &base,
            mip_levels: &mips,
        });
        sampling.samplers[3] = Some(GraphicsSampler {
            lod,
            ..sampler(Filter::Point, None)
        });
        let result = render_bound_mrt_slots(
            &vs,
            &ps,
            &inputs(&cb),
            &state,
            &[],
            &[],
            None,
            &sampling,
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.colors[0], expected.repeat(16), "case {index}");
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_sampler_lod_bias_and_clamps() {
    use xenora_dxbc::{interp::SamplerLod, msl::graphics_msl_bound_with_sampler_lod};
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = vertex();
    let base = [255, 0, 0, 255].repeat(16);
    let mip1 = [0, 255, 0, 255].repeat(4);
    let mip2 = [0, 0, 255, 255];
    let levels = [&base[..], &mip1[..], &mip2[..]];
    let colors = [metal::ColorInput {
        rgba8: &INITIAL,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    for (index, (ps, cb, lod, expected)) in sampler_lod_cases().into_iter().enumerate() {
        let mut textures = [None; 8];
        textures[6] = Some(metal::GraphicsTextureInput::Rgba8(metal::TextureMipInput {
            width: 4,
            height: 4,
            levels: &levels,
        }));
        let mut samplers = [None; 8];
        let mut native = native_sampler(Filter::Point, None);
        native.desc.min_lod = lod.minimum;
        native.desc.max_lod = lod.maximum;
        samplers[3] = Some(native);
        let sampling = metal::GraphicsSamplingInput {
            extra_vertex_registers: &[],
            textures,
            samplers,
            vertex_constants: [&[]; 8],
            pixel_constants: [&[]; 8],
        };
        let mut controls = [SamplerLod::default(); 8];
        controls[3] = lod;
        let source = graphics_msl_bound_with_sampler_lod(&vs, &ps, None, &controls).unwrap();
        let result = metal::render_pass_bound_slots(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &QUAD,
                auxiliary: &AUX,
                vertex_cbv: &cb,
                extent: [4, 4],
                colors: &colors,
                depth: None,
                texture: None,
            },
            native_pass(),
            &sampling,
            None,
        )
        .unwrap();
        assert_eq!(result.colors[0], expected.repeat(16), "case {index}");
    }
}

fn sampler_address_cases() -> [(AddressMode, Filter, f32, [u8; 4]); 6] {
    use xenora_dxbc::interp::BorderColor;
    [
        (AddressMode::Mirror, Filter::Point, 1.25, [0, 255, 0, 255]),
        (
            AddressMode::MirrorOnce,
            Filter::Point,
            -0.25,
            [255, 0, 0, 255],
        ),
        (
            AddressMode::Border(BorderColor::TransparentBlack),
            Filter::Point,
            -0.25,
            [0; 4],
        ),
        (
            AddressMode::Border(BorderColor::OpaqueBlack),
            Filter::Point,
            -0.25,
            [0, 0, 0, 255],
        ),
        (
            AddressMode::Border(BorderColor::OpaqueWhite),
            Filter::Point,
            -0.25,
            [255; 4],
        ),
        (
            AddressMode::Border(BorderColor::OpaqueBlack),
            Filter::Linear,
            0.0,
            [128, 0, 0, 255],
        ),
    ]
}

#[test]
fn sampler_mirror_and_border_addresses() {
    let vs = vertex();
    let ps = dimension_pixel(3, 0.0);
    let state = state();
    let base = Texture {
        width: 2,
        height: 1,
        rgba8: vec![255, 0, 0, 255, 0, 255, 0, 255],
    };
    for (index, (address, filter, u, expected)) in sampler_address_cases().into_iter().enumerate() {
        let cb = constants([u, 0.5, 0.0, 1.0]);
        let mut sampling = GraphicsSampling::default();
        sampling.textures[6] = Some(GraphicsTexture::Rgba8 {
            base: &base,
            mip_levels: &[],
        });
        let mut state_sampler = sampler(filter, None);
        state_sampler.state.address_u = address;
        sampling.samplers[3] = Some(state_sampler);
        let result = render_bound_mrt_slots(
            &vs,
            &ps,
            &inputs(&cb),
            &state,
            &[],
            &[],
            None,
            &sampling,
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.colors[0], expected.repeat(16), "case {index}");
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_sampler_mirror_and_border_addresses() {
    use xenora_dxbc::interp::BorderColor;
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    use xenora_texture::{AddressMode as NativeAddress, BorderColor as NativeBorder};
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = vertex();
    let ps = dimension_pixel(3, 0.0);
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    let base = [255, 0, 0, 255, 0, 255, 0, 255];
    let levels = [&base[..]];
    let colors = [metal::ColorInput {
        rgba8: &INITIAL,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    for (index, (address, filter, u, expected)) in sampler_address_cases().into_iter().enumerate() {
        let cb = constants([u, 0.5, 0.0, 1.0]);
        let mut textures = [None; 8];
        textures[6] = Some(metal::GraphicsTextureInput::Rgba8(metal::TextureMipInput {
            width: 2,
            height: 1,
            levels: &levels,
        }));
        let mut samplers = [None; 8];
        let mut native = native_sampler(filter, None);
        native.desc.address_u = match address {
            AddressMode::Mirror => NativeAddress::Mirror,
            AddressMode::MirrorOnce => NativeAddress::MirrorOnce,
            AddressMode::Border(color) => {
                native.desc.border_color = match color {
                    BorderColor::TransparentBlack => NativeBorder::TransparentBlack,
                    BorderColor::OpaqueBlack => NativeBorder::OpaqueBlack,
                    BorderColor::OpaqueWhite => NativeBorder::OpaqueWhite,
                };
                NativeAddress::ClampToBorder
            }
            _ => unreachable!(),
        };
        samplers[3] = Some(native);
        let sampling = metal::GraphicsSamplingInput {
            extra_vertex_registers: &[],
            textures,
            samplers,
            vertex_constants: [&[]; 8],
            pixel_constants: [&[]; 8],
        };
        let result = metal::render_pass_bound_slots(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &QUAD,
                auxiliary: &AUX,
                vertex_cbv: &cb,
                extent: [4, 4],
                colors: &colors,
                depth: None,
                texture: None,
            },
            native_pass(),
            &sampling,
            None,
        )
        .unwrap();
        assert_eq!(result.colors[0], expected.repeat(16), "case {index}");
    }
}

fn vertex_texture_shader() -> Shader {
    let mut vs = vec![0x0001_0050, 0];
    emit(&mut vs, 88 | (3 << 11), &[0x0010_70f2, 6, 0x5555]);
    emit(&mut vs, 90, &[0x0010_6000, 3]);
    emit(&mut vs, 95, &[0x0010_10f2, 0]);
    emit(&mut vs, 103, &[0x0010_20f2, 0, 1]);
    emit(&mut vs, 101, &[0x0010_20f2, 1]);
    emit(&mut vs, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    emit(
        &mut vs,
        72,
        &[
            0x0010_20f2,
            1,
            0x0000_4e46,
            0.5f32.to_bits(),
            0.5f32.to_bits(),
            0,
            0,
            0x0010_7e46,
            6,
            0x0010_6000,
            3,
            0x0000_4001,
            1.0f32.to_bits(),
        ],
    );
    emit(&mut vs, 62, &[]);
    decode(vs)
}

#[test]
fn vertex_and_pixel_texture_sampler_slots_are_independent() {
    use xenora_dxbc::interp::{
        GraphicsStageSampling, RasterPassOptions, render_bound_extended_stages,
    };
    let vs = vertex_texture_shader();
    let ps = dimension_pixel(3, 0.0);
    let base = Texture {
        width: 2,
        height: 2,
        rgba8: [0, 0, 0, 255].repeat(4),
    };
    let mip = [Texture {
        width: 1,
        height: 1,
        rgba8: vec![255, 0, 0, 255],
    }];
    let pixel = Texture {
        width: 2,
        height: 1,
        rgba8: vec![255, 0, 0, 255, 0, 255, 0, 255],
    };
    let mut vertex_sampling = GraphicsStageSampling::default();
    vertex_sampling.textures[6] = Some(GraphicsTexture::Rgba8 {
        base: &base,
        mip_levels: &mip,
    });
    vertex_sampling.samplers[3] = Some(sampler(Filter::Point, None));
    let mut pixel_sampling = GraphicsSampling::default();
    pixel_sampling.textures[6] = Some(GraphicsTexture::Rgba8 {
        base: &pixel,
        mip_levels: &[],
    });
    pixel_sampling.samplers[3] = Some(sampler(Filter::Point, None));
    let draw = |vertex_sampling| {
        render_bound_extended_stages(
            &vs,
            &ps,
            &inputs(&[]),
            &state(),
            RasterPassOptions {
                slots: Some(&pixel_sampling),
                ..Default::default()
            },
            vertex_sampling,
        )
    };
    assert_eq!(
        draw(Some(&vertex_sampling)).unwrap().colors[0],
        [0, 255, 0, 255].repeat(16)
    );
    assert!(draw(None).is_err());
    assert!(draw(Some(&GraphicsStageSampling::default())).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_vertex_and_pixel_texture_sampler_slots_are_independent() {
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    let gpu = NativeCompute::new().expect("native Metal device");
    let vs = vertex_texture_shader();
    let ps = dimension_pixel(3, 0.0);
    let source = graphics_msl_bound(&vs, &ps).unwrap();
    let vertex_base = [0, 0, 0, 255].repeat(4);
    let vertex_mip = [255, 0, 0, 255];
    let vertex_levels = [vertex_base.as_slice(), vertex_mip.as_slice()];
    let pixel = [255, 0, 0, 255, 0, 255, 0, 255];
    let pixel_levels = [pixel.as_slice()];
    let mut vertex = metal::GraphicsStageSamplingInput::default();
    vertex.textures[6] = Some(metal::GraphicsTextureInput::Rgba8(metal::TextureMipInput {
        width: 2,
        height: 2,
        levels: &vertex_levels,
    }));
    vertex.samplers[3] = Some(native_sampler(Filter::Point, None));
    let mut textures = [None; 8];
    textures[6] = Some(metal::GraphicsTextureInput::Rgba8(metal::TextureMipInput {
        width: 2,
        height: 1,
        levels: &pixel_levels,
    }));
    let mut samplers = [None; 8];
    samplers[3] = Some(native_sampler(Filter::Point, None));
    let pixel = metal::GraphicsSamplingInput {
        extra_vertex_registers: &[],
        textures,
        samplers,
        vertex_constants: [&[]; 8],
        pixel_constants: [&[]; 8],
    };
    let colors = [metal::ColorInput {
        rgba8: &INITIAL,
        blend: None,
        write_mask: ColorWriteMask::ALL,
    }];
    let draw = |vertex_sampling| {
        metal::render_pass_bound_extended_stages(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &QUAD,
                auxiliary: &AUX,
                vertex_cbv: &[],
                extent: [4, 4],
                colors: &colors,
                depth: None,
                texture: None,
            },
            native_pass(),
            metal::RasterPassOptions {
                graphics_sampling: Some(&pixel),
                ..Default::default()
            },
            vertex_sampling,
        )
    };
    assert_eq!(
        draw(Some(&vertex)).unwrap().colors[0],
        [0, 255, 0, 255].repeat(16)
    );
    assert!(draw(None).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_vertex_and_pixel_buffer_srvs_are_independent() {
    use xenora_dxbc::msl::graphics_msl_bound_with_stage_resources;
    use xenora_metal::{ColorWriteMask, NativeCompute, dxbc as metal};
    let gpu = NativeCompute::new().expect("native Metal device");
    let mut vs = vec![0x0001_0050, 0];
    emit(&mut vs, 161, &[0x0010_70f2, 7]);
    emit(&mut vs, 95, &[0x0010_10f2, 0]);
    emit(&mut vs, 103, &[0x0010_20f2, 0, 1]);
    emit(&mut vs, 101, &[0x0010_20f2, 1]);
    emit(&mut vs, 54, &[0x0010_20f2, 0, 0x0010_1e46, 0]);
    emit(
        &mut vs,
        165,
        &[0x0010_20f2, 1, 0x0000_4001, 4, 0x0010_7e46, 7],
    );
    emit(&mut vs, 62, &[]);
    let mut ps = vec![0x0000_0050, 0];
    emit(&mut ps, 162, &[0x0010_70f2, 7, 20]);
    emit(&mut ps, 98 | (1 << 11), &[0x0010_10f2, 0]);
    emit(&mut ps, 101, &[0x0010_20f2, 0]);
    emit(&mut ps, 104, &[1]);
    emit(
        &mut ps,
        167,
        &[
            0x0010_00f2,
            0,
            0x0000_4001,
            1,
            0x0000_4001,
            4,
            0x0010_7e46,
            7,
        ],
    );
    emit(
        &mut ps,
        0,
        &[0x0010_20f2, 0, 0x0010_1e46, 0, 0x0010_0e46, 0],
    );
    emit(&mut ps, 62, &[]);
    let (vs, ps) = (decode(vs), decode(ps));
    let vertex = [99.0f32, 0.25, 0.0, 0.5, 0.5].map(f32::to_bits);
    let pixel = [88.0f32, 88., 88., 88., 88., 77., 0.25, 0.5, 0.0, 0.5].map(f32::to_bits);
    let mut buffers = metal::GraphicsBufferInput::default();
    buffers.vertex[7] = &vertex;
    buffers.pixel[7] = &pixel;
    for stage_in in [false, true] {
        let source = graphics_msl_bound_with_stage_resources(
            &vs,
            &ps,
            None,
            &[Default::default(); 8],
            &[Default::default(); 8],
            stage_in,
            buffers.vertex.map(<[u32]>::len),
            buffers.pixel.map(<[u32]>::len),
        )
        .unwrap();
        let colors = [metal::ColorInput {
            rgba8: &INITIAL,
            blend: None,
            write_mask: ColorWriteMask::ALL,
        }];
        let result = metal::render_pass_bound_extended_resources(
            &gpu,
            &source,
            metal::RasterPassInputs {
                instance_count: 1,
                vertices: &QUAD,
                auxiliary: &AUX,
                vertex_cbv: &[],
                extent: [4, 4],
                colors: &colors,
                depth: None,
                texture: None,
            },
            native_pass(),
            metal::RasterPassOptions::default(),
            None,
            &buffers,
        )
        .unwrap();
        // Raw byte offset four selects the last four VS words. Structured
        // element one, byte offset four selects the last four PS words.
        assert_eq!(result.colors[0], [128, 128, 128, 255].repeat(16));
    }
}
